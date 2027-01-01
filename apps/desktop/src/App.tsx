import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { exit } from "@tauri-apps/api/app";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Activity,
  AlertTriangle,
  Archive,
  ArchiveRestore,
  Blocks,
  Bot,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Copy,
  Folder,
  FolderOpen,
  FolderPlus,
  GitBranch,
  HeartPulse,
  MessageSquare,
  MessageSquarePlus,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Plug,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Server,
  Settings,
  Settings2,
  SlidersHorizontal,
  Terminal,
  Trash2,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv, subscribeTauriEvent } from "./api";
import { isPlainChatFlow } from "./utils/plainChat";
import { getSessionDisplayTitle } from "./utils/sessionTitle";
import {
  clearFlowSession,
  ingestAgentDeltaBatch,
} from "./components/chat/flowSessionStore";
import {
  hydrateAssistantSummaries,
  hydrateBotMessages,
  hydrateBotScopes,
  ingestBotDeltaBatch,
  ingestRoomStreamDelta,
  ingestRoomUpdatedEvent,
  setAssistantsViewVisible,
  useBotChatStore,
  type RoomUpdatedEventPayload,
} from "./components/assistants/botChatStore";
import {
  hydrateStudioCopilotFromBackend,
  ingestStudioCopilotApproval,
  ingestStudioCopilotDelta,
  setStudioCopilotPageVisible,
  useStudioCopilot,
} from "./components/studio/studioCopilotStore";
import type { AgentStreamDeltaPayload } from "./components/chat/chatTypes";
import type { RoomStreamDeltaPayload } from "./types";
import { AboutModal } from "./components/AboutModal";
import { CommandPalette } from "./components/CommandPalette";
import {
  ContextMenuProvider,
  attachContextMenu,
  copyTextWithFeedback,
} from "./components/context-menu";
import { OnboardingWizardModal } from "./components/OnboardingWizardModal";
import { SettingsModal } from "./components/SettingsModal";
import { FlowEdgeMarkerDefs } from "./components/studio/FlowEdgeMarkerDefs";
import {
  WorkspaceConfigModal,
  type WorkspaceConfigTab,
} from "./components/WorkspaceConfigModal";
import {
  RemoveWorktreeDialog,
  type RemoveWorktreeTarget,
} from "./components/worktree/RemoveWorktreeDialog";
import { WorktreeLaunchPicker } from "./components/worktree/WorktreeLaunchPicker";
import {
  FlowLaunchForm,
  applyOrchestrationModeOverride,
  buildDefaultInputValues,
  extractWorkflowInputs,
  findMissingRequiredInputs,
  formatMissingRequiredInputs,
  serializeLaunchInputs,
} from "./components/flow/FlowLaunchForm";
import { RemoteConnectModal } from "./components/remote/RemoteConnectModal";
import { RemoteConnectionOverlay } from "./components/remote/RemoteConnectionOverlay";
import { RemotePathPickerModal } from "./components/remote/RemotePathPickerModal";
import {
  Badge,
  Button,
  Card,
  Checkbox,
  EmptyState,
  Field,
  Input,
  Modal,
  NoticeBanner,
  SegmentedControl,
  Select,
  Sheet,
  SheetHeader,
  ToastHost,
  WindowControls,
  resolveFlowDisplayStatus,
  toast,
  useEllipsisScroll,
  useWindowDragHandlers,
} from "./components/ui";
import { PluginSlotHost, PluginStatusBarItem } from "./components/plugins";
import { useI18n } from "./i18n";
import {
  SHORTCUTS,
  formatShortcut,
  getLocalProjectPathPlaceholder,
  isMacOS,
  matchesShortcut,
  setPlatformOSOverride,
  type ShortcutId,
} from "./platform";
import { useTheme } from "./theme/ThemeProvider";
import type {
  AgentProfile,
  ApprovalRecord,
  AssetMarketCatalog,
  FlowOverview,
  FlowRecord,
  IndexedUiSlot,
  MarketEntry,
  PluginDescriptor,
  RemoteConnectionStatus,
  RuntimeView,
  SessionWorktreeLaunchOption,
  SharedMcpServer,
  SharedSkill,
  WindowContext,
  WorkspaceRecord,
} from "./types";
import { ApprovalCenterView } from "./views/ApprovalCenterView";
import { AssistantsView } from "./views/AssistantsView";
import { ControlTowerView } from "./views/ControlTowerView";
import { FlowDetailView } from "./views/FlowDetailView";
import { PlainChatView } from "./views/PlainChatView";
import { MarketView, type AssetsSection } from "./views/MarketView";
import { OpsConsoleView, type OpsSection } from "./views/OpsConsoleView";
import type { SettingsSection } from "./views/SettingsView";
import {
  WorkflowStudioView,
  type WorkflowStudioHandle,
} from "./views/WorkflowStudioView";

type Tab =
  | "tower"
  | "assistants"
  | "flow"
  | "approvals"
  | "ops"
  | "studio"
  | "market"
  | "plugin";
const ONBOARDING_DISMISSED_KEY = "zeroflow.onboarding.dismissed.v4";

const DEFAULT_VISIBLE_SESSIONS = 6;

// 工作流会话已进入终态、不再存在运行中任务的状态集合
const FLOW_ENDED_STATUSES = new Set(["completed", "archived", "failed", "cancelled"]);

/**
 * 执行顶栏「编辑」菜单命令：
 * 菜单点击会暂时移走焦点，因此先恢复最近一次聚焦的可编辑控件再触发命令；
 * 粘贴优先走剪贴板 API 插入文本，不可用时回退到浏览器原生 paste 命令。
 */
function runDocumentEditCommand(actionId: string, editable: HTMLElement | null): void {
  const commandMap: Record<string, string> = {
    "menu:undo": "undo",
    "menu:redo": "redo",
    "menu:cut": "cut",
    "menu:copy": "copy",
    "menu:paste": "paste",
    "menu:select-all": "selectAll",
  };
  const command = commandMap[actionId];
  if (!command) return;

  if (editable && document.contains(editable) && document.activeElement !== editable) {
    try {
      editable.focus({ preventScroll: true });
    } catch {
      // 忽略不可聚焦元素的恢复失败
    }
  }

  try {
    if (command === "paste") {
      if (navigator.clipboard?.readText) {
        void navigator.clipboard
          .readText()
          .then((text) => {
            if (!text) return;
            if (!document.execCommand("insertText", false, text)) {
              document.execCommand("paste");
            }
          })
          .catch(() => {
            document.execCommand("paste");
          });
      } else {
        document.execCommand("paste");
      }
      return;
    }
    document.execCommand(command);
  } catch {
    // 某些 WebView 不支持旧版 execCommand，静默降级
  }
}

function compareSemverDesc(a: string, b: string): number {
  const pa = a.split(".").map((x) => Number.parseInt(x, 10) || 0);
  const pb = b.split(".").map((x) => Number.parseInt(x, 10) || 0);
  const len = Math.max(pa.length, pb.length);
  for (let i = 0; i < len; i++) {
    const diff = (pb[i] ?? 0) - (pa[i] ?? 0);
    if (diff !== 0) return diff;
  }
  return b.localeCompare(a);
}

function marketOptionKey(entry: MarketEntry): string {
  return `${entry.id}@${entry.version}`;
}

function statusDotClass(status: string): string | null {
  switch (status) {
    case "running":
      return "is-running";
    case "waiting_approval":
      return "is-warn";
    case "failed":
      return "is-err";
    case "reworking":
    case "paused":
      return "is-dynamic";
    case "archived":
      return "is-archived";
    default:
      return null;
  }
}

/** 缩短侧栏会话行中的 Worktree 分支名展示，完整分支与路径通过 tooltip 展示 */
function shortenWorktreeBranch(branch: string, maxLen = 22): string {
  const clean = branch.trim();
  if (clean.length <= maxLen) return clean;
  return `${clean.slice(0, maxLen - 1)}…`;
}

/** 从工作流启动表单输入中提取首个可读描述，用于新建 Worktree 分支模板实时预览 */
function extractLaunchHintText(inputs: Record<string, unknown>): string {
  const preferredKeys = [
    "task",
    "requirement",
    "prompt",
    "goal",
    "title",
    "description",
    "topic",
    "issue",
  ];
  for (const key of preferredKeys) {
    const val = inputs[key];
    if (typeof val === "string" && val.trim()) {
      return val.trim();
    }
  }
  for (const val of Object.values(inputs)) {
    if (typeof val === "string" && val.trim()) {
      return val.trim();
    }
  }
  return "";
}

export function App() {
  const { t, formatRelativeTime } = useI18n();
  const { resolvedMode, setMode } = useTheme();
  // 全站统一超长文本策略：悬停被省略号截断的单行文本时自动左右滚动查看
  useEllipsisScroll();
  const resolvedModeRef = useRef(resolvedMode);
  resolvedModeRef.current = resolvedMode;

  const [windowContext, setWindowContext] = useState<WindowContext | null>(null);
  const [remoteModalOpen, setRemoteModalOpen] = useState(false);
  const [remoteDirPickerOpen, setRemoteDirPickerOpen] = useState(false);

  const [tab, setTab] = useState<Tab>("tower");
  // 记录是否从总览卡片跳转至收件箱，用于展示返回入口
  const [approvalsReturnToTower, setApprovalsReturnToTower] = useState(false);
  const [marketSection, setMarketSection] = useState<AssetsSection>("workflows");
  const [opsInitialSection, setOpsInitialSection] = useState<OpsSection>("health");
  const [opsSectionNonce, setOpsSectionNonce] = useState(0);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("appearance");
  const [isMacFullscreen, setIsMacFullscreen] = useState(false);
  const [studioDirty, setStudioDirty] = useState(false);
  const [studioMounted, setStudioMounted] = useState(false);
  const studioCopilot = useStudioCopilot();
  const botChat = useBotChatStore();
  const [studioTargetEntryKey, setStudioTargetEntryKey] = useState<string | null>(null);
  const [studioDraftYaml, setStudioDraftYaml] = useState<string | null>(null);
  const [focusNodeKey, setFocusNodeKey] = useState<string | null>(null);
  const [cmdPaletteOpen, setCmdPaletteOpen] = useState(false);
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(
    () => typeof window !== "undefined" && window.innerWidth < 1120
  );
  const userToggledSidebarRef = useRef(false);
  const [windowMaximized, setWindowMaximized] = useState(false);

  const toggleSidebar = useCallback(() => {
    userToggledSidebarRef.current = true;
    setSidebarCollapsed((prev) => !prev);
  }, []);

  const openSettings = useCallback((section?: SettingsSection) => {
    if (section) setSettingsSection(section);
    setSettingsOpen(true);
  }, []);

  const windowDragHandlers = useWindowDragHandlers();

  // macOS 全屏时原生红绿灯会自动隐藏，同步移除侧栏顶部红绿灯安全区留白
  useEffect(() => {
    if (!isTauriEnv() || !isMacOS()) return;
    let active = true;
    const win = getCurrentWindow();
    const syncFs = async () => {
      try {
        const fs = await win.isFullscreen();
        if (active) setIsMacFullscreen(fs);
      } catch {
        // 忽略非原生窗口环境
      }
    };
    void syncFs();
    let unlisten: (() => void) | null = null;
    void win
      .onResized(() => {
        void syncFs();
      })
      .then((fn) => {
        if (active) unlisten = fn;
        else fn();
      })
      .catch(() => {});
    return () => {
      active = false;
      unlisten?.();
    };
  }, []);

  // 窄屏自动收起侧边栏，宽屏恢复（尊重用户在当前尺寸断点内的手动覆盖）
  useEffect(() => {
    let lastCompact = window.innerWidth < 1120;
    const onResize = () => {
      const compact = window.innerWidth < 1120;
      if (compact !== lastCompact) {
        lastCompact = compact;
        userToggledSidebarRef.current = false;
        setSidebarCollapsed(compact);
      }
    };
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const studioRef = useRef<WorkflowStudioHandle | null>(null);
  const tabRef = useRef<Tab>(tab);
  const studioDirtyRef = useRef(false);
  const bypassCloseGuardRef = useRef(false);
  const wasBackendReadyRef = useRef(false);
  const lastEditableRef = useRef<HTMLElement | null>(null);
  tabRef.current = tab;
  studioDirtyRef.current = studioDirty;

  // 离开收件箱时自动清除返回标记，避免从侧栏重新进入后仍残留返回按钮
  useEffect(() => {
    if (tab !== "approvals" && approvalsReturnToTower) {
      setApprovalsReturnToTower(false);
    }
  }, [tab, approvalsReturnToTower]);

  // 首次进入编排工坊后保持挂载，同时同步可见性给全局编排助手 store 与助手未读 store
  useEffect(() => {
    setStudioCopilotPageVisible(tab === "studio");
    setAssistantsViewVisible(tab === "assistants");
    if (tab === "studio") {
      setStudioMounted(true);
    }
  }, [tab]);

  // 记录最近一次聚焦的可编辑控件，保障非 macOS 顶栏「编辑」菜单命令作用于正确目标
  useEffect(() => {
    const onFocusIn = (e: FocusEvent) => {
      const target = e.target;
      if (
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        (target instanceof HTMLElement && target.isContentEditable)
      ) {
        lastEditableRef.current = target;
      }
    };
    document.addEventListener("focusin", onFocusIn);
    return () => document.removeEventListener("focusin", onFocusIn);
  }, []);

  const isRemote = windowContext?.mode === "remote";
  const remoteKind = isRemote ? windowContext?.target?.kind ?? null : null;
  const remoteLabel = isRemote ? windowContext?.target?.label ?? null : null;
  const isBackendReady =
    windowContext !== null &&
    (windowContext.mode === "local" || windowContext.status.phase === "connected");

  const runWithStudioGuard = useCallback((action: () => void) => {
    if (tabRef.current === "studio" && studioDirtyRef.current && studioRef.current) {
      studioRef.current.requestLeave(action, "navigate");
      return;
    }
    action();
  }, []);

  const [workspaces, setWorkspaces] = useState<WorkspaceRecord[]>([]);
  const [activeWsId, setActiveWsId] = useState<string | null>(null);
  const [flowsByWorkspace, setFlowsByWorkspace] = useState<Record<string, FlowRecord[]>>({});
  const [flowOverviews, setFlowOverviews] = useState<FlowOverview[]>([]);
  const [overviewsLoading, setOverviewsLoading] = useState(false);
  const [activeFlowId, setActiveFlowId] = useState<string | null>(null);
  const [approvals, setApprovals] = useState<ApprovalRecord[]>([]);
  const [marketEntries, setMarketEntries] = useState<MarketEntry[]>([]);
  const [assetCatalog, setAssetCatalog] = useState<AssetMarketCatalog>({
    workflows: [],
    agents: [],
    templates: [],
    plugins: [],
  });
  const [runtimeConfigs, setRuntimeConfigs] = useState<RuntimeView[]>([]);
  const [plugins, setPlugins] = useState<PluginDescriptor[]>([]);
  const [pluginUiSlots, setPluginUiSlots] = useState<IndexedUiSlot[]>([]);
  const [activePluginSlotKey, setActivePluginSlotKey] = useState<string | null>(null);
  const [pluginSlotsVersion, setPluginSlotsVersion] = useState(0);
  const [pluginViewRefreshToken, setPluginViewRefreshToken] = useState(0);
  const pluginSlotsReqSeqRef = useRef(0);
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [sharedSkills, setSharedSkills] = useState<SharedSkill[]>([]);
  const [sharedMcps, setSharedMcps] = useState<SharedMcpServer[]>([]);

  // Sidebar Projects & Sessions UI state
  const [collapsedProjects, setCollapsedProjects] = useState<Record<string, boolean>>({});
  const [expandedMoreProjects, setExpandedMoreProjects] = useState<Record<string, boolean>>({});
  const [filterPanelOpen, setFilterPanelOpen] = useState(false);
  const [sessionFilter, setSessionFilter] = useState("");
  const [showArchived, setShowArchived] = useState(false);

  // Project Modals
  const [wsModalOpen, setWsModalOpen] = useState(false);
  const [configWsTarget, setConfigWsTarget] = useState<WorkspaceRecord | null>(null);
  const [configWsInitialTab, setConfigWsInitialTab] =
    useState<WorkspaceConfigTab>("general");
  // 项目 Worktree 配置保存后递增，促使新建会话选择器实时刷新配置摘要与模板预览
  const [worktreeConfigRevision, setWorktreeConfigRevision] = useState(0);
  const [newWsName, setNewWsName] = useState("");
  const [newWsPath, setNewWsPath] = useState("");

  // New Session Modal (v4.0 动态解析 inputs Schema + 会话级 Worktree 选择)
  const [newSessionWsId, setNewSessionWsId] = useState<string | null>(null);
  const [selectedMarketKey, setSelectedMarketKey] = useState("");
  const [newSessionYaml, setNewSessionYaml] = useState<string | null>(null);
  const [newSessionInputs, setNewSessionInputs] = useState<Record<string, unknown>>({});
  // 必填项校验未通过时高亮展示的字段 key 列表
  const [newSessionInvalidKeys, setNewSessionInvalidKeys] = useState<string[]>([]);
  const [customFlowId, setCustomFlowId] = useState("");
  const [newSessionOrchMode, setNewSessionOrchMode] = useState("");
  const [creatingSession, setCreatingSession] = useState(false);
  // 新建会话模式：`workflow` 选择市场工作流资产；`chat` 为非工作流模式的普通对话（直接透传原生 Runtime）
  const [newSessionMode, setNewSessionMode] = useState<"workflow" | "chat">("workflow");
  const [newSessionWorktree, setNewSessionWorktree] =
    useState<SessionWorktreeLaunchOption>({ mode: "main" });

  // 全局共享的 Worktree 删除前安全体检弹窗目标（归档/删除会话联动触发）
  const [removeWorktreeTarget, setRemoveWorktreeTarget] =
    useState<RemoveWorktreeTarget | null>(null);

  const openWorkspaceConfig = useCallback(
    (ws: WorkspaceRecord, initialTab: WorkspaceConfigTab = "general") => {
      setConfigWsInitialTab(initialTab);
      setConfigWsTarget(ws);
    },
    []
  );

  // Delete Session Confirmation Modal
  const [deleteFlowTarget, setDeleteFlowTarget] = useState<{
    workspaceId: string;
    flow: FlowRecord;
  } | null>(null);
  // 删除运行中/未结束工作流会话时的二次确认勾选状态
  const [deleteFlowAcknowledged, setDeleteFlowAcknowledged] = useState(false);

  // Delete Project Confirmation Modal
  const [deleteWsTarget, setDeleteWsTarget] = useState<WorkspaceRecord | null>(null);
  const [deleteWsAcknowledged, setDeleteWsAcknowledged] = useState(false);
  const [deletingWorkspace, setDeletingWorkspace] = useState(false);

  // 统一菜单动作分发：macOS 原生全局菜单事件与 Windows/Linux 顶栏菜单栏共用同一入口
  const runMenuAction = useCallback(
    (actionId: string) => {
      switch (actionId) {
        case "menu:command-palette":
          setCmdPaletteOpen((prev) => !prev);
          break;
        case "menu:open-settings":
          setSettingsOpen((prev) => !prev);
          break;
        case "menu:about":
          setAboutOpen(true);
          break;
        case "menu:toggle-sidebar":
          toggleSidebar();
          break;
        case "menu:remote-connect":
          setRemoteModalOpen((prev) => !prev);
          break;
        case "menu:toggle-theme":
          setMode(resolvedModeRef.current === "dark" ? "light" : "dark");
          break;
        case "menu:add-workspace":
          setWsModalOpen(true);
          break;
        case "menu:nav-tower":
          runWithStudioGuard(() => setTab("tower"));
          break;
        case "menu:nav-approvals":
          runWithStudioGuard(() => setTab("approvals"));
          break;
        case "menu:nav-ops":
          runWithStudioGuard(() => {
            setOpsInitialSection("health");
            setOpsSectionNonce((prev) => prev + 1);
            setTab("ops");
          });
          break;
        case "menu:nav-studio":
          setTab("studio");
          break;
        case "menu:nav-market":
          runWithStudioGuard(() => setTab("market"));
          break;
        case "menu:new-local-window":
          if (isTauriEnv()) {
            void api.remoteOpenLocalWindow().catch(() => {});
          }
          break;
        case "menu:quit":
          if (isTauriEnv()) {
            // 退出前尊重编排工坊未发布草稿的离开护栏，避免直接退出丢失修改
            if (tabRef.current === "studio" && studioDirtyRef.current && studioRef.current) {
              studioRef.current.requestLeave(() => {
                void exit(0).catch(() => {});
              }, "close");
            } else {
              void exit(0).catch(() => {});
            }
          }
          break;
        case "menu:minimize":
          if (isTauriEnv()) {
            void getCurrentWindow().minimize().catch(() => {});
          }
          break;
        case "menu:toggle-maximize":
          if (isTauriEnv()) {
            void getCurrentWindow().toggleMaximize().catch(() => {});
          }
          break;
        case "menu:close-window":
          if (isTauriEnv()) {
            const win = getCurrentWindow();
            void win.close().catch(() => {
              void win.destroy().catch(() => {});
            });
          }
          break;
        case "menu:toggle-fullscreen":
          if (isTauriEnv()) {
            const win = getCurrentWindow();
            void win
              .isFullscreen()
              .then((fs) => win.setFullscreen(!fs))
              .catch(() => {});
          }
          break;
        case "menu:undo":
        case "menu:redo":
        case "menu:cut":
        case "menu:copy":
        case "menu:paste":
        case "menu:select-all":
          runDocumentEditCommand(actionId, lastEditableRef.current);
          break;
      }
    },
    [runWithStudioGuard, setMode, toggleSidebar]
  );

  const overviewByFlowId = useMemo(() => {
    const map = new Map<string, FlowOverview>();
    for (const o of flowOverviews) {
      map.set(o.flow.flow_id, o);
    }
    return map;
  }, [flowOverviews]);

  const closeDeleteFlowModal = useCallback(() => {
    setDeleteFlowTarget(null);
    setDeleteFlowAcknowledged(false);
  }, []);

  // 删除会话弹窗的运行态判定：存在活跃节点、编排繁忙或待审批即视为运行中；
  // 普通对话会话的 `running` 仅表示会话活跃，只有编排会话正在生成时才算运行中
  const deleteFlowOverview = deleteFlowTarget
    ? overviewByFlowId.get(deleteFlowTarget.flow.flow_id) ?? null
    : null;
  const deleteFlowIsPlainChat = Boolean(deleteFlowTarget && isPlainChatFlow(deleteFlowTarget.flow));
  const deleteFlowRunning = Boolean(
    deleteFlowTarget &&
      (deleteFlowOverview?.orchestrator_busy ||
        (!deleteFlowIsPlainChat &&
          (deleteFlowTarget.flow.status === "running" ||
            deleteFlowTarget.flow.status === "waiting_approval" ||
            (deleteFlowOverview?.active_nodes.length ?? 0) > 0 ||
            (deleteFlowOverview?.running_nodes ?? 0) > 0 ||
            (deleteFlowOverview?.pending_approvals ?? 0) > 0)))
  );
  // 普通对话会话没有工作流终态语义，删除时无需二次确认
  const deleteFlowUnfinished = Boolean(
    deleteFlowTarget &&
      !deleteFlowIsPlainChat &&
      !FLOW_ENDED_STATUSES.has(deleteFlowTarget.flow.status)
  );
  const deleteFlowNeedsAck = deleteFlowRunning || deleteFlowUnfinished;
  const deleteFlowActiveSummary = (() => {
    if (!deleteFlowRunning) return "";
    const parts: string[] = [];
    const busyNodes = Math.max(
      deleteFlowOverview?.active_nodes.length ?? 0,
      deleteFlowOverview?.running_nodes ?? 0
    );
    if (busyNodes > 0) parts.push(`${busyNodes} 个活跃任务`);
    if (deleteFlowOverview?.orchestrator_busy) parts.push("编排会话进行中");
    const pending = deleteFlowOverview?.pending_approvals ?? 0;
    if (pending > 0) parts.push(`${pending} 项待审批`);
    return parts.length > 0 ? `（${parts.join(" · ")}）` : "";
  })();

  const closeDeleteWsModal = useCallback(() => {
    setDeleteWsTarget(null);
    setDeleteWsAcknowledged(false);
  }, []);

  // 删除项目弹窗的会话统计与运行态判定
  const deleteWsFlows = deleteWsTarget ? flowsByWorkspace[deleteWsTarget.id] ?? [] : [];
  // 普通对话会话仅在编排会话正在生成时计入运行中，且不计入未完成工作流统计
  const deleteWsRunningCount = deleteWsFlows.filter((f) => {
    const ov = overviewByFlowId.get(f.flow_id);
    if (isPlainChatFlow(f)) return Boolean(ov?.orchestrator_busy);
    return (
      f.status === "running" ||
      f.status === "waiting_approval" ||
      Boolean(ov?.orchestrator_busy) ||
      (ov?.active_nodes.length ?? 0) > 0 ||
      (ov?.running_nodes ?? 0) > 0 ||
      (ov?.pending_approvals ?? 0) > 0
    );
  }).length;
  const deleteWsUnfinishedCount = deleteWsFlows.filter(
    (f) => !isPlainChatFlow(f) && !FLOW_ENDED_STATUSES.has(f.status)
  ).length;

  const sortedMarketEntries = useMemo(() => {
    return [...marketEntries].sort((a, b) => {
      const idCmp = a.id.localeCompare(b.id);
      if (idCmp !== 0) return idCmp;
      return compareSemverDesc(a.version, b.version);
    });
  }, [marketEntries]);

  useEffect(() => {
    if (sortedMarketEntries.length === 0) {
      if (selectedMarketKey) setSelectedMarketKey("");
      return;
    }
    const stillExists = sortedMarketEntries.some(
      (m) => marketOptionKey(m) === selectedMarketKey
    );
    if (!stillExists) {
      setSelectedMarketKey(marketOptionKey(sortedMarketEntries[0]));
    }
  }, [sortedMarketEntries, selectedMarketKey]);

  useEffect(() => {
    if (!newSessionWsId || !selectedMarketKey) {
      setNewSessionYaml(null);
      return;
    }
    const [mid, ver] = selectedMarketKey.split("@");
    let active = true;
    // 切换工作流模板时立即清空旧 YAML 与输入，避免加载期间用旧输入误创建会话
    setNewSessionYaml(null);
    setNewSessionInputs({});
    setNewSessionInvalidKeys([]);
    void api
      .marketGetYaml(mid, ver)
      .then((raw) => {
        if (!active) return;
        setNewSessionYaml(raw);
        setNewSessionInputs(buildDefaultInputValues(extractWorkflowInputs(raw)));
      })
      .catch(() => {
        if (!active) return;
        setNewSessionYaml(null);
        toast.err("加载工作流配置失败，请重新选择工作流模板");
      });
    return () => {
      active = false;
    };
  }, [newSessionWsId, selectedMarketKey]);

  const sortFlowsByUpdatedDesc = useCallback((list: FlowRecord[]): FlowRecord[] => {
    return [...list].sort((a, b) => {
      const ta = Date.parse(a.updated_at || a.created_at) || 0;
      const tb = Date.parse(b.updated_at || b.created_at) || 0;
      if (tb !== ta) return tb - ta;
      return b.flow_id.localeCompare(a.flow_id);
    });
  }, []);

  const refreshFlowOverviews = useCallback(async () => {
    setOverviewsLoading(true);
    try {
      const list = await api.listAllFlowsOverview();
      setFlowOverviews(list);
      return list;
    } catch {
      return [];
    } finally {
      setOverviewsLoading(false);
    }
  }, []);

  const refreshAllProjectFlows = useCallback(async (wsList: WorkspaceRecord[]) => {
    const entries = await Promise.all(
      wsList.map(async (ws) => {
        try {
          const list = await api.listFlows(ws.id);
          return [ws.id, sortFlowsByUpdatedDesc(list)] as const;
        } catch {
          // 瞬时请求失败时返回 null，保留已加载的旧列表避免误清空会话
          return [ws.id, null] as const;
        }
      })
    );
    let mergedMap: Record<string, FlowRecord[]> = {};
    setFlowsByWorkspace((prev) => {
      const next: Record<string, FlowRecord[]> = {};
      for (const [wsId, list] of entries) {
        next[wsId] = list ?? prev[wsId] ?? [];
      }
      mergedMap = next;
      return next;
    });
    return mergedMap;
  }, []);

  const refreshProjectFlows = useCallback(async (wsId: string) => {
    const [fl, aprs] = await Promise.all([api.listFlows(wsId), api.listApprovals()]);
    const sorted = sortFlowsByUpdatedDesc(fl);
    setFlowsByWorkspace((prev) => ({ ...prev, [wsId]: sorted }));
    setApprovals(aprs);
    return sorted;
  }, []);

  const refreshPluginUiSlots = useCallback(async () => {
    const seq = ++pluginSlotsReqSeqRef.current;
    try {
      const slots = await api.listPluginUiSlots();
      if (seq !== pluginSlotsReqSeqRef.current) return;
      setPluginUiSlots(slots);
      setPluginSlotsVersion((prev) => prev + 1);
    } catch {
      // 忽略次要的插件 UI 插槽查询失败，避免阻塞主工作台
    }
  }, []);

  const refreshAllAssetsAndPlugins = useCallback(async () => {
    const uiSlotsSeq = ++pluginSlotsReqSeqRef.current;
    try {
      const [cat, mkts, plgs, ags, sks, mcps, uiSlots] = await Promise.all([
        api.assetMarketCatalog(""),
        api.marketSearch(""),
        api.listPlugins(),
        api.listAgents(),
        api.listSharedSkills(),
        api.listSharedMcps(),
        api.listPluginUiSlots().catch(() => null),
      ]);
      setAssetCatalog(cat);
      setMarketEntries(mkts);
      setPlugins(plgs);
      setAgents(ags);
      setSharedSkills(sks);
      setSharedMcps(mcps);
      if (uiSlots !== null && uiSlotsSeq === pluginSlotsReqSeqRef.current) {
        setPluginUiSlots(uiSlots);
        setPluginSlotsVersion((prev) => prev + 1);
      }
    } catch (e) {
      toast.err(String(e));
    }
  }, []);

  const loadBootstrap = useCallback(async () => {
    const uiSlotsSeq = ++pluginSlotsReqSeqRef.current;
    try {
      const [wsList, aprs, cat, mkts, rtConfigs, plgs, ags, sks, mcps, uiSlots] = await Promise.all([
        api.listWorkspaces(),
        api.listApprovals(),
        api.assetMarketCatalog(""),
        api.marketSearch(""),
        api.listRuntimeConfigs(),
        api.listPlugins(),
        api.listAgents(),
        api.listSharedSkills(),
        api.listSharedMcps(),
        api.listPluginUiSlots().catch(() => null),
      ]);
      setWorkspaces(wsList);
      setApprovals(aprs);
      setAssetCatalog(cat);
      setMarketEntries(mkts);
      setRuntimeConfigs(rtConfigs);
      setPlugins(plgs);
      setAgents(ags);
      setSharedSkills(sks);
      setSharedMcps(mcps);
      if (uiSlots !== null && uiSlotsSeq === pluginSlotsReqSeqRef.current) {
        setPluginUiSlots(uiSlots);
        setPluginSlotsVersion((prev) => prev + 1);
      }

      const flowsMap = await refreshAllProjectFlows(wsList);
      void refreshFlowOverviews();

      if (wsList.length === 0) {
        try {
          if (!window.localStorage.getItem(ONBOARDING_DISMISSED_KEY)) {
            setOnboardingOpen(true);
          }
        } catch {
          // ignore storage errors
        }
      }

      setActiveWsId((prevWs) => {
        const chosenWs =
          prevWs && wsList.some((w) => w.id === prevWs)
            ? prevWs
            : wsList[0]?.id ?? null;
        if (chosenWs) {
          setActiveFlowId((prevFlow) => {
            if (prevFlow) {
              const existsInAny = Object.values(flowsMap).some((list) =>
                list.some((f) => f.flow_id === prevFlow)
              );
              if (existsInAny) return prevFlow;
            }
            const firstActive =
              (flowsMap[chosenWs] ?? []).find((f) => f.status !== "archived") ??
              (flowsMap[chosenWs] ?? [])[0] ??
              null;
            return firstActive?.flow_id ?? null;
          });
        }
        return chosenWs;
      });

      if (rtConfigs.length === 0 || rtConfigs.every((r) => !r.last_scanned_at)) {
        void api
          .scanLocalRuntimes()
          .then(setRuntimeConfigs)
          .catch(() => {});
      }
    } catch (e) {
      toast.err(String(e));
    }
  }, [refreshAllProjectFlows]);

  // 首帧获取当前窗口上下文（本地窗口 vs 独立 SSH/WSL 远端窗口），并订阅远端连接状态事件
  useEffect(() => {
    let active = true;
    const cleanups: Array<() => void> = [];

    void (async () => {
      let bufferedStatus: RemoteConnectionStatus | null = null;
      try {
        const unlisten = await subscribeTauriEvent<RemoteConnectionStatus>(
          "zeroflow://remote-status",
          (nextStatus) => {
            if (!active) return;
            bufferedStatus = nextStatus;
            setWindowContext((prev) =>
              prev
                ? {
                    ...prev,
                    status: nextStatus,
                    host_info: nextStatus.host_info ?? prev.host_info,
                  }
                : prev
            );
          }
        );
        if (active) {
          cleanups.push(unlisten);
        } else {
          unlisten();
          return;
        }
      } catch {
        // ignore outside native window
      }

      bufferedStatus = null;
      try {
        const ctx = await api.getWindowContext();
        if (!active) return;
        const mergedStatus = bufferedStatus ?? ctx.status;
        setWindowContext({
          ...ctx,
          status: mergedStatus,
          host_info: mergedStatus.host_info ?? ctx.host_info,
        });
        if (ctx.mode === "local" && ctx.host_info?.os) {
          setPlatformOSOverride(ctx.host_info.os);
        }
        if (ctx.mode === "remote" && ctx.target) {
          const prefix = ctx.target.kind === "wsl" ? "WSL" : "SSH";
          document.title = `ZeroFlow [${prefix}: ${ctx.target.label}]`;
        } else {
          document.title = "ZeroFlow";
        }
      } catch (e) {
        if (active) toast.err(`初始化窗口上下文失败: ${String(e)}`);
      }
    })();

    if (isTauriEnv()) {
      void subscribeTauriEvent<string>("zeroflow://menu-action", (actionId) => {
        if (active) runMenuAction(actionId);
      })
        .then((unlisten) => {
          if (active) cleanups.push(unlisten);
          else unlisten();
        })
        .catch(() => {});
    }

    const shortcutMenuMap: Array<[ShortcutId, string]> = [
      ["commandPalette", "menu:command-palette"],
      ["openSettings", "menu:open-settings"],
      ["toggleSidebar", "menu:toggle-sidebar"],
      ["remoteConnect", "menu:remote-connect"],
      ["toggleTheme", "menu:toggle-theme"],
      ["addWorkspace", "menu:add-workspace"],
      ["newWindow", "menu:new-local-window"],
      ["toggleFullscreen", "menu:toggle-fullscreen"],
      ["navTower", "menu:nav-tower"],
      ["navApprovals", "menu:nav-approvals"],
      ["navOps", "menu:nav-ops"],
      ["navStudio", "menu:nav-studio"],
      ["navMarket", "menu:nav-market"],
    ];

    const onKeyDown = (e: KeyboardEvent) => {
      const macNativeMenu = isTauriEnv() && isMacOS();
      for (const [shortcutId, menuActionId] of shortcutMenuMap) {
        const def = SHORTCUTS[shortcutId];
        if (macNativeMenu && "menuOwnedOnMac" in def && def.menuOwnedOnMac) {
          continue;
        }
        if (matchesShortcut(e, shortcutId)) {
          e.preventDefault();
          runMenuAction(menuActionId);
          return;
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);

    if (isTauriEnv()) {
      void getCurrentWindow()
        .onCloseRequested((event) => {
          if (bypassCloseGuardRef.current) return;
          if (tabRef.current === "studio" && studioDirtyRef.current && studioRef.current) {
            event.preventDefault();
            studioRef.current.requestLeave(() => {
              bypassCloseGuardRef.current = true;
              const win = getCurrentWindow();
              void win.destroy().catch(() => win.close().catch(() => {}));
            }, "close");
          }
        })
        .then((unlisten) => {
          if (active) cleanups.push(unlisten);
          else unlisten();
        })
        .catch(() => {});
    }

    return () => {
      active = false;
      window.removeEventListener("keydown", onKeyDown);
      for (const fn of cleanups) fn();
    };
  }, [runMenuAction]);

  // 仅当当前窗口绑定的后端（本地或对应远端机器）就绪后，才拉取工作台资源与订阅业务事件
  useEffect(() => {
    if (!isBackendReady) {
      wasBackendReadyRef.current = false;
      return;
    }
    if (!wasBackendReadyRef.current) {
      wasBackendReadyRef.current = true;
      void loadBootstrap();
    }
    let active = true;
    const cleanups: Array<() => void> = [];

    void subscribeTauriEvent<{
      title: string;
      summary: string;
      flow_id: string;
    }>("zeroflow://notification", (msg) => {
      if (!active) return;
      toast.warn(`${msg.flow_id} · ${msg.title} — ${msg.summary}`);
      void api.listApprovals().then((aprs) => {
        if (active) setApprovals(aprs);
      });
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<string>("zeroflow://approval-updated", () => {
      if (!active) return;
      void api.listApprovals().then((aprs) => {
        if (active) setApprovals(aprs);
      });
      void refreshFlowOverviews();
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<string>("zeroflow://flow-updated", () => {
      if (!active) return;
      void api.listWorkspaces().then((wsList) => {
        if (!active) return;
        void refreshAllProjectFlows(wsList);
      });
      void refreshFlowOverviews();
    }).then((fn) => cleanups.push(fn));

    // 订阅 Worktree 变更与 Setup 更新事件，实时同步侧栏分支微标与会话工作树状态
    void subscribeTauriEvent("zeroflow://worktree-updated", () => {
      if (!active) return;
      void api.listWorkspaces().then((wsList) => {
        if (!active) return;
        void refreshAllProjectFlows(wsList);
      });
      void refreshFlowOverviews();
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent("zeroflow://worktree-setup-updated", () => {
      if (!active) return;
      void api.listWorkspaces().then((wsList) => {
        if (!active) return;
        void refreshAllProjectFlows(wsList);
      });
    }).then((fn) => cleanups.push(fn));

    // 顶层全局订阅流式增量：切换会话或页面期间后台会话的实时内容持续累积到 flowSessionStore
    let pendingDeltas: AgentStreamDeltaPayload[] = [];
    let deltaRafId: number | null = null;
    const cancelDeltaFrame = () => {
      if (deltaRafId !== null) {
        cancelAnimationFrame(deltaRafId);
        deltaRafId = null;
      }
      pendingDeltas = [];
    };
    cleanups.push(cancelDeltaFrame);
    void subscribeTauriEvent<AgentStreamDeltaPayload>("zeroflow://agent-delta", (delta) => {
      if (!active) return;
      pendingDeltas.push(delta);
      if (deltaRafId === null) {
        deltaRafId = requestAnimationFrame(() => {
          deltaRafId = null;
          if (!active) return;
          const batch = pendingDeltas.splice(0);
          if (batch.length > 0) {
            const botBatch = batch.filter((d) => d.flow_id?.startsWith("bot:"));
            const flowBatch = batch.filter((d) => !d.flow_id?.startsWith("bot:"));
            if (botBatch.length > 0) {
              ingestBotDeltaBatch(botBatch);
            }
            if (flowBatch.length > 0) {
              ingestAgentDeltaBatch(flowBatch);
            }
          }
        });
      }
    }).then((fn) => {
      if (!active) {
        fn();
        return;
      }
      cleanups.push(fn);
    });

    void subscribeTauriEvent<{ bot_id?: string; session_scope?: string }>(
      "zeroflow://bot-messages-updated",
      (payload) => {
        if (!active || !payload?.bot_id) return;
        void hydrateBotMessages(payload.bot_id, true, payload.session_scope);
        void hydrateBotScopes(payload.bot_id);
      }
    ).then((fn) => {
      if (!active) {
        fn();
        return;
      }
      cleanups.push(fn);
    });

    void subscribeTauriEvent<RoomUpdatedEventPayload>(
      "zeroflow://room-messages-updated",
      (payload) => {
        if (!active) return;
        ingestRoomUpdatedEvent(payload ?? {});
      }
    ).then((fn) => {
      if (!active) {
        fn();
        return;
      }
      cleanups.push(fn);
    });

    void subscribeTauriEvent<RoomStreamDeltaPayload>(
      "zeroflow://room-stream-delta",
      (payload) => {
        if (!active || !payload?.room_id || !payload?.bot_id) return;
        ingestRoomStreamDelta(payload);
      }
    ).then((fn) => {
      if (!active) {
        fn();
        return;
      }
      cleanups.push(fn);
    });
    void hydrateAssistantSummaries();

    // 顶层全局订阅编排工坊助手流式增量与独立审批通道，并恢复上次或仍在运行中的会话
    void api
      .onStudioCopilotDelta((payload) => {
        if (!active) return;
        ingestStudioCopilotDelta(payload);
      })
      .then((fn) => {
        if (!active) {
          fn();
          return;
        }
        cleanups.push(fn);
      });
    void api
      .onStudioCopilotApproval((payload) => {
        if (!active) return;
        ingestStudioCopilotApproval(payload);
      })
      .then((fn) => {
        if (!active) {
          fn();
          return;
        }
        cleanups.push(fn);
      });
    void hydrateStudioCopilotFromBackend();

    // 订阅插件变更事件：实时同步侧边栏与底部状态栏插件 UI 插槽
    void subscribeTauriEvent("zeroflow://plugins-changed", () => {
      if (!active) return;
      void refreshPluginUiSlots();
    }).then((fn) => {
      if (!active) {
        fn();
        return;
      }
      cleanups.push(fn);
    });

    // 其他窗口删除项目后同步刷新项目/会话列表与当前选中项
    void subscribeTauriEvent<string>("zeroflow://workspace-updated", () => {
      if (!active) return;
      void (async () => {
        try {
          const wsList = await api.listWorkspaces();
          if (!active) return;
          setWorkspaces(wsList);
          const flowsMap = await refreshAllProjectFlows(wsList);
          if (!active) return;
          setActiveWsId((prev) =>
            prev && wsList.some((w) => w.id === prev) ? prev : wsList[0]?.id ?? null
          );
          setActiveFlowId((prev) => {
            if (
              prev &&
              Object.values(flowsMap).some((list) => list.some((f) => f.flow_id === prev))
            ) {
              return prev;
            }
            return null;
          });
          void refreshFlowOverviews();
          const aprs = await api.listApprovals();
          if (active) setApprovals(aprs);
        } catch {
          // 忽略事件驱动的刷新失败，避免打断当前界面
        }
      })();
    }).then((fn) => cleanups.push(fn));

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [
    isBackendReady,
    loadBootstrap,
    refreshAllProjectFlows,
    refreshFlowOverviews,
    refreshPluginUiSlots,
  ]);

  const handleBindProject = async () => {
    if (!newWsName.trim() || !newWsPath.trim()) return;
    try {
      const ws = await api.registerWorkspace(newWsName.trim(), newWsPath.trim());
      setWorkspaces((prev) => [ws, ...prev.filter((w) => w.id !== ws.id)]);
      setActiveWsId(ws.id);
      await refreshProjectFlows(ws.id);
      setWsModalOpen(false);
      setNewWsName("");
      setNewWsPath("");
      toast.ok(`已添加项目「${ws.name}」`);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleStartFromYaml = async (
    targetWsId: string,
    yamlStr: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    worktree?: SessionWorktreeLaunchOption | null
  ) => {
    const created = await api.startFlow(
      targetWsId,
      yamlStr,
      inputs,
      flowId,
      worktree ?? null
    );
    await refreshProjectFlows(targetWsId);
    void refreshFlowOverviews();
    setActiveWsId(targetWsId);
    setActiveFlowId(created.flow_id);
    setCollapsedProjects((prev) => ({ ...prev, [targetWsId]: false }));
    setTab("flow");
  };

  const handleStartFromMarket = async (
    targetWsId: string,
    marketId: string,
    version: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    orchestrationModeOverride?: string,
    worktree?: SessionWorktreeLaunchOption | null
  ) => {
    const rawYaml = await api.marketGetYaml(marketId, version);
    const yamlStr = applyOrchestrationModeOverride(rawYaml, orchestrationModeOverride);
    await handleStartFromYaml(targetWsId, yamlStr, inputs, flowId, worktree ?? null);
  };

  const openNewSessionModal = (
    wsId: string,
    mode: "workflow" | "chat" = "workflow",
    presetWorktree?: SessionWorktreeLaunchOption
  ) => {
    runWithStudioGuard(() => {
      if (
        sortedMarketEntries.length > 0 &&
        !sortedMarketEntries.some((m) => marketOptionKey(m) === selectedMarketKey)
      ) {
        setSelectedMarketKey(marketOptionKey(sortedMarketEntries[0]));
      }
      setNewSessionInvalidKeys([]);
      setNewSessionMode(mode);
      setNewSessionWorktree(presetWorktree ?? { mode: "main" });
      setNewSessionWsId(wsId);
    });
  };

  const handleCreateSession = async () => {
    if (!newSessionWsId) return;
    const chosenEntry =
      sortedMarketEntries.find((m) => marketOptionKey(m) === selectedMarketKey) ??
      sortedMarketEntries[0];
    if (!chosenEntry) return;
    if (newSessionYaml === null) {
      toast.warn("工作流配置加载中，请稍候再试");
      return;
    }
    if (newSessionWorktree.mode === "existing" && !newSessionWorktree.existing_path) {
      toast.warn("请选择要复用的已有 Worktree，或切换为新建 Worktree");
      return;
    }
    const fields = extractWorkflowInputs(newSessionYaml);
    const missing = findMissingRequiredInputs(fields, newSessionInputs);
    if (missing.length > 0) {
      setNewSessionInvalidKeys(missing.map((m) => m.key));
      toast.err(formatMissingRequiredInputs(missing));
      return;
    }
    setCreatingSession(true);
    try {
      const inputs = serializeLaunchInputs(fields, newSessionInputs);
      const launchHint = extractLaunchHintText(newSessionInputs);
      const worktreeOption: SessionWorktreeLaunchOption =
        newSessionWorktree.mode === "new"
          ? {
              ...newSessionWorktree,
              hint_text: newSessionWorktree.hint_text || launchHint || null,
            }
          : newSessionWorktree;
      await handleStartFromMarket(
        newSessionWsId,
        chosenEntry.id,
        chosenEntry.version,
        inputs,
        customFlowId.trim() || undefined,
        newSessionOrchMode || undefined,
        worktreeOption
      );
      setNewSessionWsId(null);
      setNewSessionInputs({});
      setNewSessionInvalidKeys([]);
      setCustomFlowId("");
      setNewSessionOrchMode("");
      setNewSessionWorktree({ mode: "main" });
      toast.ok("已启动工程工作流");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setCreatingSession(false);
    }
  };

  // 创建非工作流模式的普通对话会话：支持可选 Worktree 隔离目录，运行时与模型在对话输入框按需选择
  const handleCreatePlainChat = async (
    wsId: string,
    worktreeOption?: SessionWorktreeLaunchOption | null
  ) => {
    if (!wsId) return;
    if (worktreeOption?.mode === "existing" && !worktreeOption.existing_path) {
      toast.warn("请选择要复用的已有 Worktree，或切换为新建 Worktree");
      return;
    }
    setCreatingSession(true);
    try {
      const created = await api.startPlainChat(
        wsId,
        undefined,
        undefined,
        worktreeOption ?? null
      );
      await refreshProjectFlows(wsId);
      void refreshFlowOverviews();
      setActiveWsId(wsId);
      setActiveFlowId(created.flow_id);
      setCollapsedProjects((prev) => ({ ...prev, [wsId]: false }));
      setTab("flow");
      setNewSessionWsId(null);
      setNewSessionWorktree({ mode: "main" });
      toast.ok("已创建普通对话");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setCreatingSession(false);
    }
  };

  /**
   * 会话归档或删除后，若其绑定了独立活跃 Worktree：
   * - 检查同项目是否还有其他会话共用同一路径；有则温和提示自动保留
   * - 无其他会话共用时，拉起全局安全删除体检弹窗，由用户明确决定是否移除目录与分支
   */
  const promptWorktreeCleanupAfterSessionAction = useCallback(
    (
      wsId: string,
      flow: FlowRecord,
      actionLabel: "归档" | "删除",
      latestProjectFlows: FlowRecord[]
    ) => {
      if (!flow.worktree_path || flow.worktree_state === "removed") return;
      const otherShared = latestProjectFlows.filter((f) => {
        if (f.flow_id === flow.flow_id) return false;
        if (f.worktree_path !== flow.worktree_path) return false;
        if (f.worktree_state === "removed") return false;
        // 归档操作仅将未归档的其他会话视为仍在活跃使用该工作树
        if (actionLabel === "归档" && f.status === "archived") return false;
        return true;
      });
      if (otherShared.length > 0) {
        toast.info(
          `该 Worktree 仍被 ${otherShared.length} 个其他会话使用，已自动保留`,
          3200
        );
        return;
      }
      setRemoveWorktreeTarget({
        workspaceId: wsId,
        worktreePath: flow.worktree_path,
        branch: flow.worktree_branch ?? undefined,
        title: `${actionLabel}会话后的 Worktree 清理`,
        description: `会话「${getSessionDisplayTitle(flow)}」已${actionLabel}，可确认是否一并清理绑定的独立 Worktree`,
        excludeFlowId: flow.flow_id,
      });
    },
    []
  );

  const handleToggleArchiveSession = async (wsId: string, flow: FlowRecord) => {
    try {
      const archiving = flow.status !== "archived";
      if (archiving) {
        await api.archiveFlow(wsId, flow.flow_id);
        toast.ok("已归档会话");
      } else {
        await api.unarchiveFlow(wsId, flow.flow_id);
        toast.ok("已取消归档");
      }
      const updated = await refreshProjectFlows(wsId);
      if (archiving) {
        promptWorktreeCleanupAfterSessionAction(wsId, flow, "归档", updated);
      }
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleConfirmDeleteSession = async () => {
    if (!deleteFlowTarget) return;
    // 运行中/未结束的工作流会话必须勾选二次确认后才可删除
    if (deleteFlowNeedsAck && !deleteFlowAcknowledged) return;
    const { workspaceId, flow } = deleteFlowTarget;
    try {
      await api.deleteFlow(workspaceId, flow.flow_id);
      clearFlowSession(flow.flow_id);
      const updated = await refreshProjectFlows(workspaceId);
      if (activeFlowId === flow.flow_id) {
        const nextFlow = updated.find((f) => f.status !== "archived") ?? updated[0] ?? null;
        setActiveFlowId(nextFlow?.flow_id ?? null);
      }
      closeDeleteFlowModal();
      toast.ok("已删除会话");
      promptWorktreeCleanupAfterSessionAction(workspaceId, flow, "删除", updated);
    } catch (e) {
      toast.err(String(e));
      closeDeleteFlowModal();
    }
  };

  const handleConfirmDeleteWorkspace = async () => {
    if (!deleteWsTarget || !deleteWsAcknowledged || deletingWorkspace) return;
    const target = deleteWsTarget;
    setDeletingWorkspace(true);
    try {
      await api.deleteWorkspace(target.id);
      const removedFlowIds = new Set((flowsByWorkspace[target.id] ?? []).map((f) => f.flow_id));
      for (const fid of removedFlowIds) {
        clearFlowSession(fid);
      }
      const remaining = workspaces.filter((w) => w.id !== target.id);
      setWorkspaces(remaining);
      setFlowsByWorkspace((prev) => {
        const next = { ...prev };
        delete next[target.id];
        return next;
      });
      setFlowOverviews((prev) => prev.filter((o) => o.workspace_id !== target.id));
      setApprovals((prev) => prev.filter((a) => !removedFlowIds.has(a.flow_id)));
      setCollapsedProjects((prev) => {
        const next = { ...prev };
        delete next[target.id];
        return next;
      });
      setExpandedMoreProjects((prev) => {
        const next = { ...prev };
        delete next[target.id];
        return next;
      });
      if (newSessionWsId === target.id) setNewSessionWsId(null);
      if (configWsTarget?.id === target.id) setConfigWsTarget(null);

      if (activeWsId === target.id) {
        const nextWs = remaining[0] ?? null;
        if (nextWs) {
          let nextFlowId: string | null = null;
          try {
            const list = await api.listFlows(nextWs.id);
            const sorted = sortFlowsByUpdatedDesc(list);
            setFlowsByWorkspace((prev) => ({ ...prev, [nextWs.id]: sorted }));
            const firstActive = sorted.find((f) => f.status !== "archived") ?? sorted[0] ?? null;
            nextFlowId = firstActive?.flow_id ?? null;
          } catch {
            nextFlowId = null;
          }
          setActiveWsId(nextWs.id);
          setActiveFlowId(nextFlowId);
        } else {
          setActiveWsId(null);
          setActiveFlowId(null);
        }
      } else if (activeFlowId && removedFlowIds.has(activeFlowId)) {
        setActiveFlowId(null);
      }

      closeDeleteWsModal();
      toast.ok(`已删除项目「${target.name}」`);
      void refreshFlowOverviews();
      void api
        .listApprovals()
        .then(setApprovals)
        .catch(() => {});
    } catch (e) {
      toast.err(String(e));
      closeDeleteWsModal();
    } finally {
      setDeletingWorkspace(false);
    }
  };

  const pendingCount = approvals.filter((a) => a.status === "pending").length;
  const activeWs = workspaces.find((w) => w.id === activeWsId) ?? null;
  const newSessionWs = workspaces.find((w) => w.id === newSessionWsId) ?? null;
  const activeFlow = useMemo(() => {
    if (!activeFlowId) return null;
    if (activeWsId) {
      const hit = (flowsByWorkspace[activeWsId] ?? []).find((f) => f.flow_id === activeFlowId);
      if (hit) return hit;
    }
    // 若 activeWsId 与 activeFlowId 暂时错位，回退全局查找真实所属会话，避免误卸载当前对话视图
    for (const list of Object.values(flowsByWorkspace)) {
      const hit = list.find((f) => f.flow_id === activeFlowId);
      if (hit) return hit;
    }
    return null;
  }, [activeWsId, activeFlowId, flowsByWorkspace]);
  const effectiveFlowWsId = activeFlow?.workspace_id ?? activeWsId;

  const sidebarPluginSlots = useMemo(
    () => pluginUiSlots.filter((s) => s.kind === "sidebar"),
    [pluginUiSlots]
  );
  const statusbarPluginSlots = useMemo(
    () =>
      pluginUiSlots.filter(
        (s) => s.kind === "statusbar-item" && s.layer === "declarative"
      ),
    [pluginUiSlots]
  );
  const activeSidebarPluginSlot = useMemo(() => {
    if (!activePluginSlotKey) return null;
    return (
      sidebarPluginSlots.find(
        (s) => `${s.plugin_name}:${s.slot_id}` === activePluginSlotKey
      ) ?? null
    );
  }, [sidebarPluginSlots, activePluginSlotKey]);

  // 当前选中的插件侧边栏扩展被卸载时平滑回退到总览，避免白屏或悬空视图
  useEffect(() => {
    if (tab === "plugin" && !activeSidebarPluginSlot) {
      setActivePluginSlotKey(null);
      setTab("tower");
    }
  }, [tab, activeSidebarPluginSlot]);

  const filterNeedle = sessionFilter.trim().toLowerCase();

  const handleRefreshCurrentView = useCallback(() => {
    void (async () => {
      try {
        await Promise.all([
          refreshFlowOverviews(),
          api.listApprovals().then(setApprovals).catch(() => {}),
          activeWsId ? refreshProjectFlows(activeWsId).catch(() => []) : Promise.resolve([]),
        ]);
        toast.ok(t("ctx.refreshView"));
      } catch (e) {
        toast.err(String(e));
      }
    })();
  }, [activeWsId, refreshFlowOverviews, refreshProjectFlows, t]);

  const handleToggleThemeFromContext = useCallback(() => {
    setMode(resolvedModeRef.current === "dark" ? "light" : "dark");
  }, [setMode]);

  const attachProjectContextMenu = (
    e: React.MouseEvent,
    ws: WorkspaceRecord,
    isCollapsed: boolean,
    inCollapsedSidebar: boolean
  ) => {
    attachContextMenu(e, {
      sections: [
        {
          id: "sidebar:project-primary",
          items: [
            {
              id: "project:new-session",
              label: t("ctx.newSession"),
              icon: <MessageSquarePlus size={13} strokeWidth={1.5} />,
              onSelect: () => {
                setActiveWsId(ws.id);
                openNewSessionModal(ws.id);
              },
            },
            {
              id: "project:new-plain-chat",
              label: "新建普通对话",
              icon: <MessageSquare size={13} strokeWidth={1.5} />,
              onSelect: () => {
                setActiveWsId(ws.id);
                // 普通对话无需预选任何配置，直接创建空会话并进入
                runWithStudioGuard(() => void handleCreatePlainChat(ws.id));
              },
            },
            {
              id: "project:toggle-collapse",
              label: isCollapsed ? t("ctx.expandSessions") : t("ctx.collapseSessions"),
              icon: isCollapsed ? (
                <ChevronRight size={13} strokeWidth={1.5} />
              ) : (
                <ChevronDown size={13} strokeWidth={1.5} />
              ),
              hidden: inCollapsedSidebar,
              onSelect: () => {
                setCollapsedProjects((prev) => ({
                  ...prev,
                  [ws.id]: !prev[ws.id],
                }));
              },
            },
          ],
        },
        {
          id: "sidebar:project-meta",
          items: [
            {
              id: "project:config",
              label: t("ctx.projectConfig"),
              icon: <Settings2 size={13} strokeWidth={1.5} />,
              onSelect: () => openWorkspaceConfig(ws, "general"),
            },
            {
              id: "project:copy-path",
              label: t("ctx.copyProjectPath"),
              icon: <Copy size={13} strokeWidth={1.5} />,
              onSelect: () => {
                void copyTextWithFeedback(ws.root_path, t("ctx.copiedPath"), t("ctx.copyFailed"));
              },
            },
            {
              id: "project:copy-id",
              label: t("ctx.copyProjectId"),
              icon: <Copy size={13} strokeWidth={1.5} />,
              onSelect: () => {
                void copyTextWithFeedback(ws.id, t("ctx.copiedId"), t("ctx.copyFailed"));
              },
            },
          ],
        },
        {
          id: "sidebar:project-danger",
          items: [
            {
              id: "project:delete",
              label: `${t("nav.deleteProject")}…`,
              icon: <Trash2 size={13} strokeWidth={1.5} />,
              danger: true,
              onSelect: () => {
                setDeleteWsAcknowledged(false);
                setDeleteWsTarget(ws);
              },
            },
          ],
        },
      ],
    });
  };

  const attachSessionContextMenu = (
    e: React.MouseEvent,
    ws: WorkspaceRecord,
    flow: FlowRecord,
    title: string,
    isSelected: boolean,
    isArchived: boolean
  ) => {
    attachContextMenu(e, {
      sections: [
        {
          id: "sidebar:session-primary",
          items: [
            {
              id: "session:open",
              label: t("ctx.openSession"),
              icon: <FolderOpen size={13} strokeWidth={1.5} />,
              disabled: isSelected,
              onSelect: () => {
                runWithStudioGuard(() => {
                  setActiveWsId(ws.id);
                  setActiveFlowId(flow.flow_id);
                  setTab("flow");
                });
              },
            },
            {
              id: "session:archive",
              label: isArchived ? t("nav.unarchiveSession") : t("nav.archiveSession"),
              icon: isArchived ? (
                <ArchiveRestore size={13} strokeWidth={1.5} />
              ) : (
                <Archive size={13} strokeWidth={1.5} />
              ),
              onSelect: () => {
                void handleToggleArchiveSession(ws.id, flow);
              },
            },
          ],
        },
        {
          id: "sidebar:session-copy",
          items: [
            {
              id: "session:copy-title",
              label: t("ctx.copySessionTitle"),
              icon: <Copy size={13} strokeWidth={1.5} />,
              onSelect: () => {
                void copyTextWithFeedback(title, t("ctx.copiedTitle"), t("ctx.copyFailed"));
              },
            },
            {
              id: "session:copy-id",
              label: t("ctx.copySessionId"),
              icon: <Copy size={13} strokeWidth={1.5} />,
              onSelect: () => {
                void copyTextWithFeedback(flow.flow_id, t("ctx.copiedId"), t("ctx.copyFailed"));
              },
            },
          ],
        },
        {
          id: "sidebar:session-danger",
          items: [
            {
              id: "session:delete",
              label: `${t("nav.deleteSession")}…`,
              icon: <Trash2 size={13} strokeWidth={1.5} />,
              danger: true,
              onSelect: () => {
                setDeleteFlowAcknowledged(false);
                setDeleteFlowTarget({ workspaceId: ws.id, flow });
              },
            },
          ],
        },
      ],
    });
  };

  const reserveMacTrafficLights = isTauriEnv() && isMacOS() && !isMacFullscreen;
  const sidebarToggleHint = `${
    sidebarCollapsed ? t("nav.expandSidebar") : t("nav.collapseSidebar")
  } (${formatShortcut("toggleSidebar")})`;

  // 侧栏收起态时，在右侧首张 Sheet 的外置标题行左侧注入精准避让占位，让位于固定驻留的左上角控制带
  const collapsedSidebarExpandBtn = sidebarCollapsed ? (
    <span
      className={`zf-corner-clearance ${reserveMacTrafficLights ? "is-mac-overlay" : ""}`.trim()}
      aria-hidden="true"
    />
  ) : undefined;

  return (
    <ContextMenuProvider
      onOpenCommandPalette={() => setCmdPaletteOpen(true)}
      onRefreshView={handleRefreshCurrentView}
      onToggleSidebar={toggleSidebar}
      onToggleTheme={handleToggleThemeFromContext}
      onOpenSettings={() => openSettings()}
      onRunEditCommand={runDocumentEditCommand}
    >
      <div
        className={`zf-window-frame ${isTauriEnv() ? "is-tauri" : ""} ${
          windowMaximized ? "is-maximized" : ""
        } ${remoteKind === "ssh" ? "is-remote-ssh" : ""} ${
          remoteKind === "wsl" ? "is-remote-wsl" : ""
        }`.trim()}
      >
      {/* 全局常驻工作流曲线圆角微弧端头定义 */}
      <FlowEdgeMarkerDefs />

      {/* Windows / Linux 右上角极简悬置窗口控制按钮（无顶部菜单栏） */}
      <WindowControls onMaximizedChange={setWindowMaximized} />

      <ToastHost />

      {isRemote && windowContext?.target && windowContext.status.phase !== "connected" ? (
        <RemoteConnectionOverlay
          target={windowContext.target}
          status={windowContext.status}
          onStatusUpdated={(nextStatus) =>
            setWindowContext((prev) =>
              prev
                ? {
                    ...prev,
                    status: nextStatus,
                    host_info: nextStatus.host_info ?? prev.host_info,
                  }
                : prev
            )
          }
          onCloseWindow={() => {
            if (isTauriEnv()) {
              const win = getCurrentWindow();
              void win.close().catch(() => {
                void win.destroy().catch(() => {});
              });
            }
          }}
        />
      ) : (
      <div
        className={`zf-app-shell ${sidebarCollapsed ? "is-collapsed" : ""}`.trim()}
        data-mac-lights={reserveMacTrafficLights ? "true" : "false"}
      >
        {/* 左上角极简无 Logo 控制带：原地驻留，不随侧栏收起跳动 */}
        <div
          className={`zf-corner-controls ${reserveMacTrafficLights ? "is-mac-overlay" : ""}`.trim()}
          data-tauri-drag-region
          onMouseDown={windowDragHandlers.onMouseDown}
        >
          <Button
            variant="ghost"
            size="icon"
            className="zf-corner-icon-btn"
            title={sidebarToggleHint}
            aria-label={sidebarCollapsed ? t("nav.expandSidebar") : t("nav.collapseSidebar")}
            onClick={toggleSidebar}
          >
            {sidebarCollapsed ? (
              <PanelLeftOpen size={15} strokeWidth={1.5} />
            ) : (
              <PanelLeftClose size={15} strokeWidth={1.5} />
            )}
          </Button>
          <Button
            variant="ghost"
            size="icon"
            className="zf-corner-icon-btn"
            title={`${t("nav.searchCommands")} (${formatShortcut("commandPalette")})`}
            aria-label={t("nav.searchCommands")}
            onClick={() => setCmdPaletteOpen(true)}
          >
            <Search size={15} strokeWidth={1.5} />
          </Button>
        </div>

        <aside
          className={`zf-sidebar ${sidebarCollapsed ? "is-collapsed" : ""}`.trim()}
          aria-hidden={sidebarCollapsed || undefined}
        >
          {/* 顶部 44px 底座拖拽安全区（左上角极简控制带覆盖于此行，绝不堆砌 Logo） */}
          <div
            className="zf-sidebar-topbar"
            data-tauri-drag-region
            onMouseDown={windowDragHandlers.onMouseDown}
          />
          <div className="zf-sidebar-scroll">
          {/* 工作台核心顶层导航 */}
          <div className="zf-nav-group">

            <button
              type="button"
              title={`${t("nav.tower")} (${formatShortcut("navTower")})`}
              className={`zf-nav-item ${tab === "tower" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("tower"))}
            >
              <span className="zf-nav-item-main">
                <Activity size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">{t("nav.tower")}</span>}
              </span>
            </button>

            <button
              type="button"
              title={
                botChat.totalUnread > 0
                  ? `助手 · ${botChat.totalUnread} 条未读${botChat.totalHasMentionMe ? "（有人@我）" : ""}`
                  : "助手（可组合 Bot 与 IM 通道）"
              }
              className={`zf-nav-item ${tab === "assistants" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("assistants"))}
            >
              <span className="zf-nav-item-main">
                <span className="zf-nav-icon-wrap">
                  <Bot size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                  {sidebarCollapsed && botChat.totalUnread > 0 && (
                    <span
                      className="zf-unread-badge is-nav-collapsed zf-tabular"
                      aria-label={`${botChat.totalUnread} 条未读消息`}
                    >
                      {botChat.totalUnread > 99 ? "99+" : botChat.totalUnread}
                    </span>
                  )}
                </span>
                {!sidebarCollapsed && <span className="zf-nav-label">助手</span>}
              </span>
              {!sidebarCollapsed && botChat.totalUnread > 0 && (
                <span
                  className={`zf-nav-count-badge zf-tabular ${
                    botChat.totalHasMentionMe ? "is-mention" : ""
                  }`.trim()}
                  aria-label={`${botChat.totalUnread} 条未读消息`}
                >
                  {botChat.totalUnread > 99 ? "99+" : botChat.totalUnread}
                </span>
              )}
            </button>

            <button
              type="button"
              title={`${t("nav.approvals")} (${formatShortcut("navApprovals")})`}
              className={`zf-nav-item ${tab === "approvals" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("approvals"))}
            >
              <span className="zf-nav-item-main">
                <CheckSquare size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">{t("nav.approvals")}</span>}
              </span>
              {!sidebarCollapsed && pendingCount > 0 && (
                <span className="zf-nav-count-badge zf-tabular" aria-label={`${pendingCount} 项待审`}>
                  {pendingCount}
                </span>
              )}
            </button>

            <button
              type="button"
              title={`${t("nav.ops")} (${formatShortcut("navOps")})`}
              className={`zf-nav-item ${tab === "ops" ? "is-active" : ""}`.trim()}
              onClick={() =>
                runWithStudioGuard(() => {
                  setOpsInitialSection("health");
                  setOpsSectionNonce((prev) => prev + 1);
                  setTab("ops");
                })
              }
            >
              <span className="zf-nav-item-main">
                <HeartPulse size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">{t("nav.ops")}</span>}
              </span>
            </button>

            <button
              type="button"
              title={`${
                studioCopilot.anyBusy
                  ? `${t("nav.studio")} · 编排助手运行中`
                  : studioCopilot.anyPendingApprovals
                  ? `${t("nav.studio")} · 编排助手待确认`
                  : studioCopilot.anyUnreadProposal
                  ? `${t("nav.studio")} · 编排助手有新提案`
                  : studioDirty
                  ? t("nav.studioDirty")
                  : t("nav.studio")
              } (${formatShortcut("navStudio")})`}
              className={`zf-nav-item ${tab === "studio" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("studio")}
            >
              <span className="zf-nav-item-main">
                <Workflow size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">{t("nav.studio")}</span>}
              </span>
              {(studioCopilot.anyBusy ||
                studioCopilot.anyPendingApprovals ||
                studioCopilot.anyUnreadProposal ||
                studioDirty) && (
                <span className="zf-studio-nav-indicators">
                  {studioCopilot.anyBusy ? (
                    <span
                      className="zf-studio-nav-busy-dot"
                      title="编排助手运行中"
                      aria-label="编排助手运行中"
                    />
                  ) : studioCopilot.anyPendingApprovals || studioCopilot.anyUnreadProposal ? (
                    <span
                      className="zf-studio-nav-unread-dot"
                      title={
                        studioCopilot.anyPendingApprovals
                          ? "编排助手待确认"
                          : "编排助手有新提案"
                      }
                      aria-label={
                        studioCopilot.anyPendingApprovals
                          ? "编排助手待确认"
                          : "编排助手有新提案"
                      }
                    />
                  ) : null}
                  {studioDirty && (
                    <span
                      className="zf-studio-nav-dirty-dot"
                      title={t("common.unsaved")}
                      aria-label={t("nav.studioDirty")}
                    />
                  )}
                </span>
              )}
            </button>

            <button
              type="button"
              title={`${t("nav.market")} (${formatShortcut("navMarket")})`}
              className={`zf-nav-item ${tab === "market" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("market"))}
            >
              <span className="zf-nav-item-main">
                <Blocks size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">{t("nav.market")}</span>}
              </span>
            </button>
          </div>

          {/* 插件侧边栏扩展视图分组 */}
          {sidebarPluginSlots.length > 0 && (
            <div className="zf-nav-group">
              {!sidebarCollapsed && (
                <div className="zf-nav-group-header">
                  <span>扩展</span>
                </div>
              )}
              {sidebarPluginSlots.map((slot) => {
                const slotKey = `${slot.plugin_name}:${slot.slot_id}`;
                const isSelected = tab === "plugin" && activePluginSlotKey === slotKey;
                return (
                  <button
                    key={slotKey}
                    type="button"
                    title={`${slot.title} (${slot.plugin_name})`}
                    aria-label={slot.title}
                    className={`zf-nav-item ${isSelected ? "is-active" : ""}`.trim()}
                    onClick={() =>
                      runWithStudioGuard(() => {
                        setActivePluginSlotKey(slotKey);
                        setTab("plugin");
                      })
                    }
                  >
                    <span className="zf-nav-item-main">
                      <Puzzle size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
                      {!sidebarCollapsed && (
                        <span className="zf-nav-label">{slot.title}</span>
                      )}
                    </span>
                  </button>
                );
              })}
            </div>
          )}

          {/* 项目与所属会话列表 */}
          <div className="zf-nav-group zf-projects-group">
            {!sidebarCollapsed ? (
              <div className="zf-nav-group-header zf-projects-header">
                <span>{t("nav.projects")}</span>
                <div className="zf-projects-header-actions">
                  <button
                    type="button"
                    className={`zf-sidebar-icon-btn ${filterPanelOpen || showArchived || sessionFilter ? "is-active" : ""}`.trim()}
                    title={t("nav.searchSessions")}
                    aria-label={t("nav.searchSessions")}
                    onClick={() => setFilterPanelOpen((prev) => !prev)}
                  >
                    <SlidersHorizontal size={13} />
                  </button>
                  <button
                    type="button"
                    className="zf-sidebar-icon-btn"
                    title={`${t("nav.addProject")} (${formatShortcut("addWorkspace")})`}
                    aria-label={t("nav.addProject")}
                    onClick={() => setWsModalOpen(true)}
                  >
                    <FolderPlus size={13} />
                  </button>
                </div>
              </div>
            ) : (
              <div style={{ display: "flex", justifyContent: "center", marginBottom: 4 }}>
                <Button
                  variant="ghost"
                  size="icon"
                  title={`${t("nav.addProject")} (${formatShortcut("addWorkspace")})`}
                  onClick={() => setWsModalOpen(true)}
                >
                  <FolderPlus size={14} />
                </Button>
              </div>
            )}

            {!sidebarCollapsed && filterPanelOpen && (
              <div className="zf-projects-filter-bar">
                <Input
                  leftIcon={<Search size={14} strokeWidth={1.5} />}
                  placeholder={t("nav.searchSessions")}
                  value={sessionFilter}
                  onChange={(e) => setSessionFilter(e.target.value)}
                />
                <Checkbox
                  checked={showArchived}
                  onChange={setShowArchived}
                  label={t("nav.showArchived")}
                />
              </div>
            )}

            {workspaces.length === 0 ? (
              !sidebarCollapsed && (
                <div className="zf-projects-empty">
                  <span>{t("nav.noProjects")}</span>
                  <Button variant="ghost" size="xs" onClick={() => setWsModalOpen(true)}>
                    <FolderPlus size={12} /> {t("nav.addProject")}
                  </Button>
                </div>
              )
            ) : (
              <div className="zf-projects-list">
                {workspaces.map((ws) => {
                  const isProjectActive = activeWsId === ws.id;
                  const isCollapsed = Boolean(collapsedProjects[ws.id]);
                  const allFlows = flowsByWorkspace[ws.id] ?? [];
                  const visibleCandidates = allFlows.filter((f) => {
                    if (!showArchived && f.status === "archived") return false;
                    if (!filterNeedle) return true;
                    const title = getSessionDisplayTitle(f).toLowerCase();
                    return (
                      title.includes(filterNeedle) ||
                      f.workflow_name.toLowerCase().includes(filterNeedle) ||
                      f.flow_id.toLowerCase().includes(filterNeedle) ||
                      (f.worktree_branch ?? "").toLowerCase().includes(filterNeedle)
                    );
                  });

                  const showAll = Boolean(expandedMoreProjects[ws.id]) || Boolean(filterNeedle);
                  const shownFlows = showAll
                    ? visibleCandidates
                    : visibleCandidates.slice(0, DEFAULT_VISIBLE_SESSIONS);
                  const remainingCount = Math.max(
                    0,
                    visibleCandidates.length - shownFlows.length
                  );

                  if (sidebarCollapsed) {
                    return (
                      <button
                        key={ws.id}
                        type="button"
                        title={`${ws.name}\n${ws.root_path}`}
                        className={`zf-nav-item ${isProjectActive ? "is-active" : ""}`.trim()}
                        onContextMenu={(e) => attachProjectContextMenu(e, ws, isCollapsed, true)}
                        onClick={() => {
                          runWithStudioGuard(() => {
                            setActiveWsId(ws.id);
                            const firstFlow =
                              allFlows.find((f) => f.status !== "archived") ?? allFlows[0] ?? null;
                            if (firstFlow) {
                              setActiveFlowId(firstFlow.flow_id);
                              setTab("flow");
                            }
                          });
                        }}
                      >
                        <span className="zf-nav-item-main">
                          <Folder size={15} style={{ flexShrink: 0 }} />
                        </span>
                      </button>
                    );
                  }

                  return (
                    <div key={ws.id} className="zf-project-block">
                      <div
                        className={`zf-project-row ${isProjectActive ? "is-active" : ""}`.trim()}
                        onContextMenu={(e) => attachProjectContextMenu(e, ws, isCollapsed, false)}
                      >
                        <button
                          type="button"
                          className="zf-project-row-main"
                          title={`${ws.name}\n${ws.root_path}`}
                          onClick={() => {
                            // 仅在尚未选中任何会话时同步切换 activeWsId，避免折叠/展开其他项目时顶掉当前对话
                            if (!activeFlowId) {
                              setActiveWsId(ws.id);
                            }
                            setCollapsedProjects((prev) => ({
                              ...prev,
                              [ws.id]: !prev[ws.id],
                            }));
                          }}
                        >
                          {isCollapsed ? (
                            <Folder size={14} className="zf-project-folder-icon" />
                          ) : (
                            <FolderOpen size={14} className="zf-project-folder-icon" />
                          )}
                          <span className="zf-project-name">{ws.name}</span>
                        </button>

                        <div className="zf-project-row-actions">
                          <button
                            type="button"
                            className="zf-sidebar-icon-btn"
                            title={`在「${ws.name}」中新建会话`}
                            aria-label={`在 ${ws.name} 中新建会话`}
                            onClick={(e) => {
                              e.stopPropagation();
                              setActiveWsId(ws.id);
                              openNewSessionModal(ws.id);
                            }}
                          >
                            <Plus size={13} />
                          </button>
                          <button
                            type="button"
                            className="zf-sidebar-icon-btn"
                            title={`配置项目「${ws.name}」`}
                            aria-label={`配置项目 ${ws.name}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              openWorkspaceConfig(ws, "general");
                            }}
                          >
                            <Settings2 size={12} />
                          </button>
                          <button
                            type="button"
                            className="zf-sidebar-icon-btn is-danger"
                            title={`${t("nav.deleteProject")}「${ws.name}」`}
                            aria-label={`${t("nav.deleteProject")} ${ws.name}`}
                            onClick={(e) => {
                              e.stopPropagation();
                              setDeleteWsAcknowledged(false);
                              setDeleteWsTarget(ws);
                            }}
                          >
                            <Trash2 size={12} />
                          </button>
                        </div>
                      </div>

                      {!isCollapsed && (
                        <div className="zf-project-sessions">
                          {shownFlows.length === 0 ? (
                            <button
                              type="button"
                              className="zf-session-empty-action"
                              onClick={() => {
                                setActiveWsId(ws.id);
                                openNewSessionModal(ws.id);
                              }}
                            >
                              {filterNeedle ? t("nav.noMatchingSessions") : t("nav.newSession")}
                            </button>
                          ) : (
                            <>
                              {shownFlows.map((flow) => {
                                const isSelected =
                                  tab === "flow" && activeFlowId === flow.flow_id;
                                const title = getSessionDisplayTitle(flow);
                                const ov = overviewByFlowId.get(flow.flow_id);
                                const displayStatus = ov
                                  ? resolveFlowDisplayStatus({
                                      flowStatus: flow.status,
                                      orchestratorBusy: ov.orchestrator_busy,
                                      activeNodeCount: ov.active_nodes.length,
                                      runningNodeCount: ov.running_nodes,
                                      interruptedNodeCount: ov.interrupted_nodes,
                                      pendingApprovalCount: ov.pending_approvals,
                                    })
                                  : flow.status;
                                const dotCls = statusDotClass(displayStatus);
                                const relTime = formatRelativeTime(
                                  flow.updated_at || flow.created_at
                                );
                                const isArchived = flow.status === "archived";
                                // 普通对话会话：空闲时用对话图标代替工作流状态点，正在生成时仍展示运行中状态点
                                const plainChatIdle =
                                  isPlainChatFlow(flow) && displayStatus !== "running";
                                const hasActiveWorktree = Boolean(
                                  flow.worktree_branch && flow.worktree_state !== "removed"
                                );
                                const wtState = flow.worktree_state ?? null;
                                const wtTooltip = hasActiveWorktree
                                  ? `\nWorktree：${flow.worktree_branch}${
                                      flow.worktree_path ? ` (${flow.worktree_path})` : ""
                                    }${
                                      wtState === "missing"
                                        ? " · 目录缺失"
                                        : wtState === "setup_failed"
                                        ? " · Setup 失败"
                                        : wtState === "preparing"
                                        ? " · 初始化中"
                                        : ""
                                    }`
                                  : "";

                                return (
                                  <div
                                    key={flow.flow_id}
                                    className={`zf-session-row ${isSelected ? "is-active" : ""} ${isArchived ? "is-archived" : ""} ${hasActiveWorktree ? "has-worktree" : ""}`.trim()}
                                    onContextMenu={(e) =>
                                      attachSessionContextMenu(
                                        e,
                                        ws,
                                        flow,
                                        title,
                                        isSelected,
                                        isArchived
                                      )
                                    }
                                  >
                                    <button
                                      type="button"
                                      className="zf-session-row-main"
                                      title={
                                        isPlainChatFlow(flow)
                                          ? `${title} · 普通对话 (${flow.flow_id})${plainChatIdle ? "" : ` · ${displayStatus}`}${wtTooltip}`
                                          : `${title}\n${flow.workflow_name} (${flow.flow_id}) · ${displayStatus}${wtTooltip}`
                                      }
                                      onClick={() => {
                                        runWithStudioGuard(() => {
                                          setActiveWsId(ws.id);
                                          setActiveFlowId(flow.flow_id);
                                          setTab("flow");
                                        });
                                      }}
                                    >
                                      {plainChatIdle ? (
                                        <MessageSquare
                                          size={12}
                                          strokeWidth={1.5}
                                          className="zf-session-kind-icon"
                                          aria-hidden="true"
                                        />
                                      ) : (
                                        dotCls && (
                                          <span
                                            className={`zf-session-dot ${dotCls}`}
                                            aria-hidden="true"
                                          />
                                        )
                                      )}
                                      <span className="zf-session-main-text">
                                        <span className="zf-session-title">{title}</span>
                                        {hasActiveWorktree && flow.worktree_branch && (
                                          <span
                                            className={`zf-wt-sidebar-tag ${
                                              wtState === "missing"
                                                ? "is-missing"
                                                : wtState === "setup_failed"
                                                ? "is-warn"
                                                : ""
                                            }`.trim()}
                                            title={`分支：${flow.worktree_branch}${
                                              flow.worktree_path ? `\n路径：${flow.worktree_path}` : ""
                                            }`}
                                          >
                                            <GitBranch
                                              size={11}
                                              strokeWidth={1.5}
                                              className="zf-wt-sidebar-icon"
                                              aria-hidden="true"
                                            />
                                            <span className="zf-wt-sidebar-branch">
                                              {shortenWorktreeBranch(flow.worktree_branch)}
                                            </span>
                                            {(wtState === "missing" ||
                                              wtState === "setup_failed") && (
                                              <span
                                                className={`zf-wt-sidebar-state-dot ${
                                                  wtState === "missing" ? "is-err" : "is-warn"
                                                }`}
                                                aria-hidden="true"
                                              />
                                            )}
                                          </span>
                                        )}
                                      </span>
                                    </button>

                                    <span className="zf-session-time zf-tabular">{relTime}</span>

                                    <div className="zf-session-row-actions">
                                      <button
                                        type="button"
                                        className="zf-sidebar-icon-btn"
                                        title={isArchived ? t("nav.unarchiveSession") : t("nav.archiveSession")}
                                        aria-label={isArchived ? t("nav.unarchiveSession") : t("nav.archiveSession")}
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          void handleToggleArchiveSession(ws.id, flow);
                                        }}
                                      >
                                        {isArchived ? (
                                          <ArchiveRestore size={12} />
                                        ) : (
                                          <Archive size={12} />
                                        )}
                                      </button>
                                      <button
                                        type="button"
                                        className="zf-sidebar-icon-btn is-danger"
                                        title={t("nav.deleteSession")}
                                        aria-label={t("nav.deleteSession")}
                                        onClick={(e) => {
                                          e.stopPropagation();
                                          setDeleteFlowAcknowledged(false);
                                          setDeleteFlowTarget({ workspaceId: ws.id, flow });
                                        }}
                                      >
                                        <Trash2 size={12} />
                                      </button>
                                    </div>
                                  </div>
                                );
                              })}

                              {remainingCount > 0 && (
                                <button
                                  type="button"
                                  className="zf-session-more-btn"
                                  onClick={() =>
                                    setExpandedMoreProjects((prev) => ({
                                      ...prev,
                                      [ws.id]: true,
                                    }))
                                  }
                                >
                                  {t("nav.expandMore", { count: remainingCount })}
                                </button>
                              )}

                              {showAll &&
                                !filterNeedle &&
                                visibleCandidates.length > DEFAULT_VISIBLE_SESSIONS && (
                                  <button
                                    type="button"
                                    className="zf-session-more-btn"
                                    onClick={() =>
                                      setExpandedMoreProjects((prev) => ({
                                        ...prev,
                                        [ws.id]: false,
                                      }))
                                    }
                                  >
                                    {t("nav.collapse")}
                                  </button>
                                )}
                            </>
                          )}
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>

        {/* 侧栏底部紧凑 L1 声明式插件状态栏插槽 */}
        {!sidebarCollapsed && statusbarPluginSlots.length > 0 && (
          <div
            style={{
              paddingTop: 8,
              paddingBottom: 8,
              borderTop: "1px solid var(--zf-border-subtle)",
              display: "flex",
              flexDirection: "column",
              gap: 4,
            }}
          >
            {statusbarPluginSlots.map((slot) => (
              <PluginStatusBarItem
                key={`${slot.plugin_name}:${slot.slot_id}`}
                slot={slot}
                context={{ workspaceId: activeWsId }}
                refreshKey={pluginSlotsVersion}
              />
            ))}
          </div>
        )}

        {/* 左下角：VS Code 风格远程连接入口 + 设置 */}
        <div className="zf-sidebar-footer">
          <button
            type="button"
            title={
              isRemote && remoteLabel
                ? `${remoteKind === "wsl" ? "WSL" : "SSH"} · ${remoteLabel}`
                : `${t("nav.remote")} · SSH / WSL (${formatShortcut("remoteConnect")})`
            }
            className={`zf-nav-item zf-sidebar-remote-btn ${
              remoteKind === "ssh"
                ? "is-remote-ssh"
                : remoteKind === "wsl"
                  ? "is-remote-wsl"
                  : ""
            }`.trim()}
            onClick={() => setRemoteModalOpen(true)}
          >
            <span className="zf-nav-item-main">
              {remoteKind === "wsl" ? (
                <Terminal size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
              ) : remoteKind === "ssh" ? (
                <Server size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
              ) : (
                <Plug size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
              )}
              {!sidebarCollapsed && (
                <span className="zf-nav-label">
                  {isRemote && remoteLabel
                    ? `${remoteKind === "wsl" ? "WSL" : "SSH"}: ${remoteLabel}`
                    : t("nav.remote")}
                </span>
              )}
            </span>
          </button>

          <button
            type="button"
            title={`${t("nav.settings")} (${formatShortcut("openSettings")})`}
            className={`zf-nav-item zf-sidebar-settings-btn ${settingsOpen ? "is-active" : ""}`.trim()}
            onClick={() => openSettings()}
          >
            <span className="zf-nav-item-main">
              <Settings size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
              {!sidebarCollapsed && <span className="zf-nav-label">{t("nav.settings")}</span>}
            </span>
          </button>
        </div>
      </aside>

      <main className="zf-main-shell">
        <div className="zf-content-viewport">
          {tab === "assistants" && (
            <AssistantsView
              leadingSlot={collapsedSidebarExpandBtn}
              runtimeConfigs={runtimeConfigs}
              onOpenChannelSettings={() => openSettings("channels")}
            />
          )}

          {tab === "tower" && (
            <div key="tower" className="zf-view-enter">
            <ControlTowerView
              leadingSlot={collapsedSidebarExpandBtn}
              overviews={flowOverviews}
              workspaces={workspaces}
              marketEntries={sortedMarketEntries}
              runtimeConfigs={runtimeConfigs}
              loading={overviewsLoading}
              onRefresh={async () => {
                await refreshFlowOverviews();
                const aprs = await api.listApprovals();
                setApprovals(aprs);
              }}
              onOpenFlow={(wsId, flowId, nodeKey) => {
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                if (nodeKey) setFocusNodeKey(nodeKey);
                setTab("flow");
              }}
              onOpenApprovals={() => {
                setApprovalsReturnToTower(true);
                setTab("approvals");
              }}
              onOpenStudio={() => setTab("studio")}
              onAddWorkspace={() => setWsModalOpen(true)}
              onStartFlow={handleStartFromMarket}
            />
            </div>
          )}

          {effectiveFlowWsId && activeFlowId && !isPlainChatFlow(activeFlow) && (
            <div
              className={tab === "flow" ? "zf-view-enter" : ""}
              style={{
                display: tab === "flow" ? "flex" : "none",
                flexDirection: "column",
                flex: 1,
                minHeight: 0,
              }}
            >
              <FlowDetailView
                leadingSlot={collapsedSidebarExpandBtn}
                workspaceId={effectiveFlowWsId}
                flowId={activeFlowId}
                runtimeConfigs={runtimeConfigs}
                agents={agents}
                sharedMcps={sharedMcps}
                activeWorkspace={
                  workspaces.find((w) => w.id === effectiveFlowWsId) ?? activeWs
                }
                focusNodeKey={focusNodeKey}
                onFocusNodeConsumed={() => setFocusNodeKey(null)}
                isVisible={tab === "flow"}
                onOpenApprovals={() => {
                setApprovalsReturnToTower(true);
                setTab("approvals");
              }}
                onOpenSettings={() => openSettings("runtimes")}
                onAgentsUpdated={setAgents}
                onWorktreeChanged={() => {
                  void refreshProjectFlows(effectiveFlowWsId);
                  void refreshFlowOverviews();
                }}
                onFlowForked={(forkedFlow) => {
                  void (async () => {
                    await refreshProjectFlows(forkedFlow.workspace_id);
                    void refreshFlowOverviews();
                    setActiveWsId(forkedFlow.workspace_id);
                    setActiveFlowId(forkedFlow.flow_id);
                    setCollapsedProjects((prev) => ({
                      ...prev,
                      [forkedFlow.workspace_id]: false,
                    }));
                    setTab("flow");
                  })();
                }}
                onOpenPlaybookInStudio={(playbookYaml, publishedEntryKey) => {
                  void (async () => {
                    if (publishedEntryKey) {
                      const mkts = await api.marketSearch("");
                      setMarketEntries(mkts);
                      setStudioDraftYaml(null);
                      setStudioTargetEntryKey(publishedEntryKey);
                    } else {
                      setStudioTargetEntryKey(null);
                      setStudioDraftYaml(playbookYaml);
                    }
                    setTab("studio");
                  })();
                }}
              />
            </div>
          )}

          {effectiveFlowWsId && activeFlowId && activeFlow && isPlainChatFlow(activeFlow) && (
            <div
              className={tab === "flow" ? "zf-view-enter" : ""}
              style={{
                display: tab === "flow" ? "flex" : "none",
                flexDirection: "column",
                flex: 1,
                minHeight: 0,
              }}
            >
              <PlainChatView
                key={activeFlowId}
                leadingSlot={collapsedSidebarExpandBtn}
                workspaceId={effectiveFlowWsId}
                flowId={activeFlowId}
                flow={activeFlow}
                runtimeConfigs={runtimeConfigs}
                activeWorkspace={
                  workspaces.find((w) => w.id === effectiveFlowWsId) ?? activeWs
                }
                isVisible={tab === "flow"}
                onOpenSettings={() => openSettings("runtimes")}
                onOpenApprovals={() => runWithStudioGuard(() => setTab("approvals"))}
                onWorktreeChanged={() => {
                  void refreshProjectFlows(effectiveFlowWsId);
                  void refreshFlowOverviews();
                }}
              />
            </div>
          )}

          {tab === "flow" && !(activeWsId && activeFlowId) && (
            <Sheet ariaLabel="会话空态">
              <SheetHeader
                leadingSlot={collapsedSidebarExpandBtn}
                reserveWindowControls
                title={activeWs ? activeWs.name : "项目会话"}
              />
              <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center", padding: 24 }}>
                {workspaces.length === 0 ? (
                  <Card style={{ maxWidth: 440, width: "100%" }} padding="lg">
                    <EmptyState
                      icon={<FolderPlus size={20} strokeWidth={1.5} />}
                      title={isRemote ? `添加远端项目 (${remoteLabel ?? "Remote"})` : "添加项目"}
                      description={
                        isRemote
                          ? "绑定远端仓库目录，任务仅在远端执行。"
                          : "绑定代码仓库目录后即可发起工作流会话。"
                      }
                      action={
                        <Button variant="primary" size="md" onClick={() => setWsModalOpen(true)}>
                          <FolderPlus size={14} strokeWidth={1.5} /> 添加项目
                        </Button>
                      }
                    />
                  </Card>
                ) : (
                  <Card style={{ maxWidth: 440, width: "100%" }} padding="lg">
                    <EmptyState
                      icon={<MessageSquarePlus size={20} strokeWidth={1.5} />}
                      title={activeWs ? `「${activeWs.name}」暂无会话` : "选择或新建会话"}
                      description="选择左侧已有会话，新建工作流会话，或直接与运行时发起普通对话。"
                      action={
                        activeWs ? (
                          <div style={{ display: "flex", gap: 8, justifyContent: "center" }}>
                            <Button
                              variant="primary"
                              size="md"
                              onClick={() => openNewSessionModal(activeWs.id)}
                            >
                              <Plus size={14} strokeWidth={1.5} /> 新建会话
                            </Button>
                            <Button
                              variant="secondary"
                              size="md"
                              onClick={() => runWithStudioGuard(() => void handleCreatePlainChat(activeWs.id))}
                            >
                              <MessageSquare size={14} strokeWidth={1.5} /> 新建普通对话
                            </Button>
                          </div>
                        ) : undefined
                      }
                    />
                  </Card>
                )}
              </div>
            </Sheet>
          )}

          {tab === "approvals" && (
            <div key="approvals" className="zf-view-enter">
            <ApprovalCenterView
              leadingSlot={collapsedSidebarExpandBtn}
              workspaceId={activeWsId}
              workspaces={workspaces}
              flowsByWorkspace={flowsByWorkspace}
              agents={agents}
              runtimeConfigs={runtimeConfigs}
              approvals={approvals}
              onRefresh={async () => {
                const list = await api.listApprovals();
                setApprovals(list);
                void refreshFlowOverviews();
                if (activeWsId) await refreshProjectFlows(activeWsId);
              }}
              onJumpToFlowNode={(wsId, flowId, nodeKey) => {
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                setFocusNodeKey(nodeKey);
                setTab("flow");
              }}
              onBack={
                approvalsReturnToTower
                  ? () => {
                      setApprovalsReturnToTower(false);
                      setTab("tower");
                    }
                  : undefined
              }
              backLabel="返回总览"
            />
            </div>
          )}

          {tab === "ops" && (
            <div key="ops" className="zf-view-enter">
            <OpsConsoleView
              initialSection={opsInitialSection}
              initialSectionNonce={opsSectionNonce}
              leadingSlot={collapsedSidebarExpandBtn}
              workspaces={workspaces}
              activeWorkspaceId={activeWsId}
              flowOverviews={flowOverviews}
              runtimeConfigs={runtimeConfigs}
              onOpenUsageSettings={() => openSettings("usage")}
              onStartSessionInWorktree={(wsId, worktreePath, branch) => {
                setActiveWsId(wsId);
                openNewSessionModal(wsId, "workflow", {
                  mode: "existing",
                  existing_path: worktreePath,
                  branch_name: branch,
                });
              }}
              onOpenProjectWorktreeConfig={(ws) => openWorkspaceConfig(ws, "worktree")}
              onJumpToFlowNode={(wsId, flowId, nodeKey) => {
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                setFocusNodeKey(nodeKey ?? null);
                setTab("flow");
              }}
            />
            </div>
          )}

          {(studioMounted || tab === "studio") && (
            <div
              className={tab === "studio" ? "zf-view-enter" : ""}
              style={{
                display: tab === "studio" ? "flex" : "none",
                flexDirection: "column",
                flex: 1,
                minHeight: 0,
              }}
            >
              <WorkflowStudioView
                ref={studioRef}
                leadingSlot={collapsedSidebarExpandBtn}
                marketEntries={marketEntries}
                assetPlugins={assetCatalog.plugins}
                runtimeConfigs={runtimeConfigs}
                agents={agents}
                sharedSkills={sharedSkills}
                sharedMcps={sharedMcps}
                workspaces={workspaces}
                activeWorkspaceId={activeWsId}
                initialEntryKey={studioTargetEntryKey}
                onInitialEntryConsumed={() => setStudioTargetEntryKey(null)}
                initialDraftYaml={studioDraftYaml}
                onInitialDraftConsumed={() => setStudioDraftYaml(null)}
                isVisible={tab === "studio"}
                onDirtyChange={setStudioDirty}
                onAgentsUpdated={setAgents}
                onRunWorkflowYaml={handleStartFromYaml}
                onPublished={refreshAllAssetsAndPlugins}
              />
            </div>
          )}

          {tab === "market" && (
            <div key="market" className="zf-view-enter">
            <MarketView
              leadingSlot={collapsedSidebarExpandBtn}
              initialSection={marketSection}
              catalog={assetCatalog}
              agents={agents}
              runtimeConfigs={runtimeConfigs}
              sharedSkills={sharedSkills}
              sharedMcps={sharedMcps}
              hasWorkspace={activeWsId !== null}
              isRemote={isRemote}
              remoteLabel={remoteLabel}
              onRefreshAssets={refreshAllAssetsAndPlugins}
              onInstantiate={async (mid, ver) => {
                if (!activeWsId) return;
                await handleStartFromMarket(activeWsId, mid, ver, {});
              }}
              onOpenInStudio={(entryKey) => {
                setStudioTargetEntryKey(entryKey);
                setTab("studio");
              }}
              onAgentsUpdated={setAgents}
              onSharedSkillsUpdated={setSharedSkills}
              onSharedMcpsUpdated={setSharedMcps}
            />
            </div>
          )}

          {tab === "plugin" && activeSidebarPluginSlot && (
            <div
              key={`plugin:${activeSidebarPluginSlot.plugin_name}:${activeSidebarPluginSlot.slot_id}`}
              className="zf-view-enter"
              style={{
                display: "flex",
                flexDirection: "column",
                flex: 1,
                minHeight: 0,
              }}
            >
              <Sheet ariaLabel={activeSidebarPluginSlot.title}>
                <SheetHeader
                  leadingSlot={collapsedSidebarExpandBtn}
                  reserveWindowControls
                  left={
                    <div
                      data-tauri-drag-region
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 8,
                        minWidth: 0,
                      }}
                    >
                      <Puzzle
                        size={15}
                        strokeWidth={1.5}
                        style={{ color: "var(--zf-text-secondary)", flexShrink: 0 }}
                      />
                      <span
                        className="zf-truncate"
                        style={{
                          fontSize: "var(--zf-text-sm)",
                          fontWeight: 600,
                          color: "var(--zf-text-primary)",
                        }}
                      >
                        {activeSidebarPluginSlot.title}
                      </span>
                      <Badge variant="neutral" mono>
                        {activeSidebarPluginSlot.plugin_name}
                      </Badge>
                      <Badge
                        variant={
                          activeSidebarPluginSlot.layer === "iframe" ? "info" : "neutral"
                        }
                      >
                        {activeSidebarPluginSlot.layer === "iframe"
                          ? "L2 沙箱"
                          : "L1 声明式"}
                      </Badge>
                    </div>
                  }
                  right={
                    <Button
                      variant="ghost"
                      size="icon"
                      title="刷新扩展视图"
                      aria-label="刷新扩展视图"
                      onClick={() => setPluginViewRefreshToken((prev) => prev + 1)}
                    >
                      <RefreshCw size={14} strokeWidth={1.5} />
                    </Button>
                  }
                />
                <div
                  style={{
                    flex: 1,
                    minHeight: 0,
                    display: "flex",
                    flexDirection: "column",
                    overflow: "hidden",
                  }}
                >
                  <PluginSlotHost
                    slot={activeSidebarPluginSlot}
                    context={{ workspaceId: activeWsId }}
                    showHeader={false}
                    externalRefreshToken={pluginViewRefreshToken}
                  />
                </div>
              </Sheet>
            </div>
          )}
        </div>
      </main>

      {/* 添加项目 Modal */}
      <Modal
        open={wsModalOpen}
        onClose={() => setWsModalOpen(false)}
        title={t("nav.addProject")}
        footer={
          <>
            <Button variant="ghost" onClick={() => setWsModalOpen(false)}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              disabled={!newWsName.trim() || !newWsPath.trim()}
              onClick={() => void handleBindProject()}
            >
              {t("common.add")}
            </Button>
          </>
        }
      >
        <Field label={t("nav.projectName")}>
          <Input
            placeholder="ZeroFlow"
            value={newWsName}
            onChange={(e) => setNewWsName(e.target.value)}
          />
        </Field>
        <Field label={isRemote ? `${t("nav.remotePath")} (${remoteLabel ?? "Remote"})` : t("nav.localPath")}>
          <div style={{ display: "flex", gap: 8 }}>
            <Input
              className="zf-mono"
              placeholder={isRemote ? "/home/user/projects/demo" : getLocalProjectPathPlaceholder()}
              value={newWsPath}
              onChange={(e) => setNewWsPath(e.target.value)}
            />
            <Button
              variant="secondary"
              onClick={async () => {
                if (isRemote) {
                  setRemoteDirPickerOpen(true);
                  return;
                }
                if (!isTauriEnv()) return;
                const picked = await open({ directory: true, multiple: false });
                if (typeof picked === "string") {
                  setNewWsPath(picked);
                  if (!newWsName.trim()) {
                    const seg = picked.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
                    if (seg) setNewWsName(seg);
                  }
                }
              }}
            >
              <FolderOpen size={14} /> 浏览
            </Button>
          </div>
        </Field>
      </Modal>

      {/* 新建会话 Modal：工作流会话（选择市场工作流资产）或普通对话（直接透传原生 Runtime），共用 Worktree 选择器 */}
      <Modal
        open={newSessionWsId !== null}
        onClose={() => setNewSessionWsId(null)}
        title={
          newSessionWs
            ? `${newSessionMode === "chat" ? "新建普通对话" : "新建会话"} · ${newSessionWs.name}`
            : "新建会话"
        }
        size="md"
        footer={
          <>
            <Button variant="ghost" onClick={() => setNewSessionWsId(null)}>
              取消
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={
                creatingSession ||
                (newSessionMode === "workflow" && sortedMarketEntries.length === 0)
              }
              onClick={() =>
                void (newSessionMode === "chat"
                  ? newSessionWsId && handleCreatePlainChat(newSessionWsId, newSessionWorktree)
                  : handleCreateSession())
              }
            >
              <Play size={14} strokeWidth={1.5} /> {creatingSession ? "创建中…" : "创建"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <SegmentedControl
            size="sm"
            value={newSessionMode}
            onChange={setNewSessionMode}
            options={[
              { value: "workflow", label: "工作流会话" },
              { value: "chat", label: "普通对话" },
            ]}
          />

          {newSessionWsId && (
            <WorktreeLaunchPicker
              key={`${newSessionWsId}:${worktreeConfigRevision}`}
              workspaceId={newSessionWsId}
              value={newSessionWorktree}
              onChange={setNewSessionWorktree}
              hintText={
                newSessionMode === "workflow"
                  ? extractLaunchHintText(newSessionInputs)
                  : undefined
              }
              onOpenProjectWorktreeConfig={
                newSessionWs
                  ? () => openWorkspaceConfig(newSessionWs, "worktree")
                  : undefined
              }
            />
          )}

          {newSessionMode === "chat" ? (
            <NoticeBanner tone="info" icon={<MessageSquare size={14} strokeWidth={1.5} />}>
              普通对话不编排工作流，直接使用运行时的开发能力在选定工作目录中工作，并自动接入 ZeroFlow 统一提问与权限审批（禁用原生提问，内置 `zeroflow-ui` MCP 与 `zf` 工具）；运行时与模型在对话输入框中按需选择，创建后即可直接开始对话。
            </NoticeBanner>
          ) : (
            <>
              <Field label="工作流资产">
                <Select
                  value={selectedMarketKey}
                  onChange={(e) => setSelectedMarketKey(e.target.value)}
                >
                  {sortedMarketEntries.map((m) => {
                    const matchedWf = assetCatalog.workflows.find(
                      (w) =>
                        w.entry_key === marketOptionKey(m) ||
                        (w.plugin_id === m.id && w.version === m.version)
                    );
                    const labelId = matchedWf?.id ?? m.id;
                    return (
                      <option key={marketOptionKey(m)} value={marketOptionKey(m)}>
                        {m.name} ({labelId}@{m.version})
                      </option>
                    );
                  })}
                </Select>
              </Field>
              <FlowLaunchForm
                workflowYaml={newSessionYaml}
                values={newSessionInputs}
                onChangeValues={(next) => {
                  setNewSessionInputs(next);
                  if (newSessionInvalidKeys.length > 0) setNewSessionInvalidKeys([]);
                }}
                invalidKeys={newSessionInvalidKeys}
                customFlowId={customFlowId}
                onChangeCustomFlowId={setCustomFlowId}
                orchestrationMode={newSessionOrchMode}
                onChangeOrchestrationMode={setNewSessionOrchMode}
              />
            </>
          )}
        </div>
      </Modal>

      {/* 删除会话确认 Modal（运行中的工作流需二次确认） */}
      <Modal
        open={deleteFlowTarget !== null}
        onClose={closeDeleteFlowModal}
        title={deleteFlowRunning ? "删除运行中的工作流" : "删除会话"}
        footer={
          <>
            <Button variant="ghost" onClick={closeDeleteFlowModal}>
              取消
            </Button>
            <Button
              variant="danger"
              disabled={deleteFlowNeedsAck && !deleteFlowAcknowledged}
              onClick={() => void handleConfirmDeleteSession()}
            >
              {deleteFlowRunning ? "终止运行并删除" : "确认删除"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
            删除会话{" "}
            <strong>
              {deleteFlowTarget ? getSessionDisplayTitle(deleteFlowTarget.flow) : ""}
            </strong>{" "}
            及关联交付记录？此操作不可撤销。
          </div>
          {deleteFlowRunning ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该工作流正在运行{deleteFlowActiveSummary}。删除将立即终止正在运行的任务，并永久清除全部节点任务、对话记录、交付物与审批记录。
            </NoticeBanner>
          ) : deleteFlowUnfinished ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该工作流尚未结束，删除后全部节点任务、对话记录、交付物与审批记录将被永久清除。
            </NoticeBanner>
          ) : null}
          {deleteFlowNeedsAck && (
            <Checkbox
              checked={deleteFlowAcknowledged}
              onChange={setDeleteFlowAcknowledged}
              label={
                deleteFlowRunning
                  ? "我已知晓：删除将立即终止正在运行的任务并永久清除全部记录"
                  : "我已知晓：删除后不可恢复"
              }
            />
          )}
        </div>
      </Modal>

      {/* 删除项目确认 Modal（含运行中会话风险提示与强制二次确认） */}
      <Modal
        open={deleteWsTarget !== null}
        onClose={() => {
          if (deletingWorkspace) return;
          closeDeleteWsModal();
        }}
        title={deleteWsRunningCount > 0 ? "删除运行中的项目" : t("nav.deleteProject")}
        size="md"
        footer={
          <>
            <Button variant="ghost" disabled={deletingWorkspace} onClick={closeDeleteWsModal}>
              取消
            </Button>
            <Button
              variant="danger"
              disabled={!deleteWsAcknowledged || deletingWorkspace}
              onClick={() => void handleConfirmDeleteWorkspace()}
            >
              {deletingWorkspace
                ? "删除中…"
                : deleteWsRunningCount > 0
                  ? "终止运行并删除项目"
                  : "确认删除项目"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
            删除项目 <strong>{deleteWsTarget?.name ?? ""}</strong>
            {deleteWsFlows.length > 0
              ? ` 及其全部 ${deleteWsFlows.length} 个会话与关联交付记录`
              : " 及其关联配置"}
            ？此操作不可撤销。
          </div>
          {deleteWsTarget && (
            <div
              className="zf-mono"
              style={{
                fontSize: "var(--zf-text-2xs)",
                color: "var(--zf-text-muted)",
                overflowWrap: "anywhere",
              }}
            >
              {deleteWsTarget.root_path}
            </div>
          )}
          {deleteWsRunningCount > 0 ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该项目下有 {deleteWsRunningCount} 个正在运行的工作流会话。删除将立即终止正在运行的任务，并永久清除项目下全部节点任务、对话记录、交付物与审批记录。
            </NoticeBanner>
          ) : deleteWsUnfinishedCount > 0 ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              该项目下有 {deleteWsUnfinishedCount} 个尚未结束的工作流会话。删除后全部节点任务、对话记录、交付物与审批记录将被永久清除。
            </NoticeBanner>
          ) : null}
          <NoticeBanner tone="info">
            仅解除 ZeroFlow 的项目绑定，并清除受管数据与项目目录下的 .zeroflow 镜像，不会删除项目目录中的源代码文件。
          </NoticeBanner>
          <Checkbox
            checked={deleteWsAcknowledged}
            onChange={setDeleteWsAcknowledged}
            label={
              deleteWsRunningCount > 0
                ? "我已知晓：删除将立即终止正在运行的任务并永久清除项目下全部记录"
                : "我已知晓：删除后该项目及其全部会话不可恢复"
            }
          />
        </div>
      </Modal>

      {/* 项目配置 Modal */}
      <WorkspaceConfigModal
        open={configWsTarget !== null}
        workspace={configWsTarget}
        initialTab={configWsInitialTab}
        sharedSkills={sharedSkills}
        sharedMcps={sharedMcps}
        onClose={() => setConfigWsTarget(null)}
        onSaved={(updated) => {
          setWorkspaces((prev) => prev.map((w) => (w.id === updated.id ? updated : w)));
          setWorktreeConfigRevision((prev) => prev + 1);
          toast.ok(`已保存项目「${updated.name}」配置`);
        }}
      />

      {/* 全局共享 Worktree 安全删除体检弹窗（会话归档/删除联动） */}
      <RemoveWorktreeDialog
        open={removeWorktreeTarget !== null}
        target={removeWorktreeTarget}
        onClose={() => setRemoveWorktreeTarget(null)}
        onRemoved={() => {
          if (removeWorktreeTarget) {
            void refreshProjectFlows(removeWorktreeTarget.workspaceId);
          }
          void refreshFlowOverviews();
        }}
      />

      {/* 远端目录选择器（仅远端窗口使用，只浏览远端主机文件系统） */}
      {isRemote && (
        <RemotePathPickerModal
          open={remoteDirPickerOpen}
          onClose={() => setRemoteDirPickerOpen(false)}
          mode="directory"
          title="选择远端项目目录"
          hostLabel={remoteLabel ?? undefined}
          initialPath={newWsPath || undefined}
          onSelect={(picked) => {
            setNewWsPath(picked);
            if (!newWsName.trim()) {
              const seg = picked.replace(/[\\/]+$/, "").split(/[\\/]/).pop();
              if (seg) setNewWsName(seg);
            }
          }}
        />
      )}
      </div>
      )}

      {/* SSH / WSL 远程连接管理弹窗（本地窗口与远端窗口均可随时呼出） */}
      <RemoteConnectModal
        open={remoteModalOpen}
        onClose={() => setRemoteModalOpen(false)}
        windowContext={windowContext}
      />

      {/* 独立居中设置弹窗（左侧纵向分类导航，不打断当前背景工作区） */}
      <SettingsModal
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
        initialSection={settingsSection}
        runtimeConfigs={runtimeConfigs}
        onRuntimeConfigsUpdated={setRuntimeConfigs}
        plugins={plugins}
        onPluginsUpdated={setPlugins}
        onOpenAssetPackages={() => {
          setMarketSection("packages");
          runWithStudioGuard(() => setTab("market"));
        }}
        isRemote={isRemote}
        remoteLabel={remoteLabel}
        onOpenOnboarding={() => setOnboardingOpen(true)}
        onOpenAbout={() => setAboutOpen(true)}
      />

      {/* 关于 ZeroFlow 弹窗（macOS 系统菜单、设置弹窗与命令面板共用入口） */}
      <AboutModal open={aboutOpen} onClose={() => setAboutOpen(false)} />

      {/* 全局命令面板 (Ctrl+K / Cmd+K) */}
      <CommandPalette
        open={cmdPaletteOpen}
        onClose={() => setCmdPaletteOpen(false)}
        overviews={flowOverviews}
        workspaces={workspaces}
        pendingApprovals={pendingCount}
        onNavigateTab={(nextTab) =>
          runWithStudioGuard(() => {
            if (nextTab === "ops") {
              setOpsInitialSection("health");
              setOpsSectionNonce((prev) => prev + 1);
            }
            setTab(nextTab);
          })
        }
        onOpenOpsSection={(sec) =>
          runWithStudioGuard(() => {
            setOpsInitialSection(sec);
            setOpsSectionNonce((prev) => prev + 1);
            setTab("ops");
          })
        }
        onOpenSettings={() => openSettings()}
        onOpenSettingsSection={(sec) => openSettings(sec)}
        onOpenFlow={(wsId, flowId) =>
          runWithStudioGuard(() => {
            setActiveWsId(wsId);
            setActiveFlowId(flowId);
            setTab("flow");
          })
        }
        onNewSession={(wsId) => openNewSessionModal(wsId)}
        onAddWorkspace={() => setWsModalOpen(true)}
        onNewLocalWindow={
          isTauriEnv()
            ? () => {
                void api.remoteOpenLocalWindow().catch(() => {});
              }
            : undefined
        }
        onOpenRemoteConnect={() => setRemoteModalOpen(true)}
        onToggleTheme={handleToggleThemeFromContext}
        onOpenAbout={() => setAboutOpen(true)}
      />

      {/* 首启工程环境初始化向导 */}
      <OnboardingWizardModal
        open={onboardingOpen}
        onClose={() => {
          setOnboardingOpen(false);
          try {
            window.localStorage.setItem(ONBOARDING_DISMISSED_KEY, "1");
          } catch {
            // ignore
          }
        }}
        runtimeConfigs={runtimeConfigs}
        onRuntimeConfigsUpdated={setRuntimeConfigs}
        sharedSkills={sharedSkills}
        onSharedSkillsUpdated={setSharedSkills}
        sharedMcps={sharedMcps}
        onSharedMcpsUpdated={setSharedMcps}
        isRemote={isRemote}
        onWorkspaceCreated={async (ws) => {
          setWorkspaces((prev) => [ws, ...prev.filter((w) => w.id !== ws.id)]);
          setActiveWsId(ws.id);
          await refreshProjectFlows(ws.id);
          await refreshFlowOverviews();
          setTab("tower");
        }}
      />
      </div>
    </ContextMenuProvider>
  );
}
