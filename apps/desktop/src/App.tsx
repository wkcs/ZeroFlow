import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { exit } from "@tauri-apps/api/app";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  Activity,
  Archive,
  ArchiveRestore,
  Blocks,
  Bot,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Copy,
  FolderOpen,
  FolderPlus,
  HeartPulse,
  MessageSquare,
  MessageSquarePlus,
  PanelLeftClose,
  PanelLeftOpen,
  Plus,
  Puzzle,
  RefreshCw,
  Search,
  Settings,
  Settings2,
  SlidersHorizontal,
  Trash2,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv, subscribeTauriEvent } from "./api";
import {
  connectHost,
  getHostStoreSnapshot,
  makeDisconnectedHostStatus,
  reconnectHostNow,
  refreshHostInventory,
  refreshHostRuntimes,
  subscribeHostEvent,
  useHostStore,
  waitForHostEventListenerReady,
} from "./stores/hostStore";
import { isPlainChatFlow } from "./utils/plainChat";
import { getSessionDisplayTitle } from "./utils/sessionTitle";
import {
  clearFlowSession,
  handleRuntimeOptionsUpdatedEvent,
  handleRuntimePermissionEvent,
  ingestAgentDeltaBatch,
  makeFlowSessionKey,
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
import type {
  RoomStreamDeltaPayload,
  RuntimeOptionsUpdatedPayload,
  RuntimePermissionEventPayload,
} from "./types";
import {
  ContextMenuProvider,
  attachContextMenu,
  copyTextWithFeedback,
} from "./components/context-menu";
import { FlowEdgeMarkerDefs } from "./components/studio/FlowEdgeMarkerDefs";
import { AppModals } from "./components/layout/AppModals";
import { SidebarHostGroups } from "./components/layout/SidebarHostGroups";
import { SidebarProjectBlock } from "./components/layout/SidebarProjectBlock";
import {
  type WorkspaceConfigTab,
} from "./components/WorkspaceConfigModal";
import {
  type RemoveWorktreeTarget,
} from "./components/worktree/RemoveWorktreeDialog";
import {
  applyOrchestrationModeOverride,
  buildDefaultInputValues,
  extractWorkflowInputs,
  findMissingRequiredInputs,
  formatMissingRequiredInputs,
  serializeLaunchInputs,
} from "./components/flow/FlowLaunchForm";
import { HostQuickPopover } from "./components/remote/HostQuickPopover";
import {
  Badge,
  Button,
  Card,
  Checkbox,
  EmptyState,
  Input,
  Sheet,
  SheetHeader,
  ToastHost,
  WindowControls,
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
import {
  LOCAL_HOST_ID,
  type AgentProfile,
  type ApprovalRecord,
  type AssetMarketCatalog,
  type FlowOverview,
  type FlowRecord,
  type HostEventEnvelope,
  type HostId,
  type HostStatusSnapshot,
  type IndexedUiSlot,
  type MarketEntry,
  type PluginDescriptor,
  type RuntimeView,
  type SessionWorktreeLaunchOption,
  type SharedMcpServer,
  type SharedSkill,
  type WindowContext,
  type WorkspaceRecord,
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
const EMPTY_HOST_RUNTIMES: RuntimeView[] = [];
const EMPTY_HOST_AGENTS: AgentProfile[] = [];
/** 模块级冷启动 CLI 动作事件缓冲，防御 React StrictMode 首次卸载丢弃已 drain 事件。 */
let pendingCliDrainPromise: Promise<void> | null = null;
let bufferedCliEvents: HostEventEnvelope[] = [];

// 工作流会话已进入终态、不再存在运行中任务的状态集合
const FLOW_ENDED_STATUSES = new Set(["completed", "archived", "failed", "cancelled"]);

/** 带所属主机标识的工作区条目（严格区分本机与远端同名工作区）。 */
interface HostWorkspaceItem {
  hostId: HostId;
  workspace: WorkspaceRecord;
}

/** 构造跨主机唯一工作区键。 */
function makeWsKey(hostId: HostId, workspaceId: string): string {
  return `${hostId}::${workspaceId}`;
}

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
  const hostStore = useHostStore();
  const [remoteModalOpen, setRemoteModalOpen] = useState(false);
  const [remoteDirPickerOpen, setRemoteDirPickerOpen] = useState(false);
  const [collapsedHosts, setCollapsedHosts] = useState<Record<HostId, boolean>>({});
  const [connectingHostId, setConnectingHostId] = useState<HostId | null>(null);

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

  // 单窗口多机架构：本机主窗口初始化完成即可进入工作台，远端离线永不阻塞主界面
  const isBackendReady = windowContext !== null;

  const runWithStudioGuard = useCallback((action: () => void) => {
    if (tabRef.current === "studio" && studioDirtyRef.current && studioRef.current) {
      studioRef.current.requestLeave(action, "navigate");
      return;
    }
    action();
  }, []);

  const [workspaceItems, setWorkspaceItems] = useState<HostWorkspaceItem[]>([]);
  const workspaceItemsRef = useRef<HostWorkspaceItem[]>(workspaceItems);
  workspaceItemsRef.current = workspaceItems;
  const [activeHostId, setActiveHostId] = useState<HostId>(LOCAL_HOST_ID);
  const [activeWsId, setActiveWsId] = useState<string | null>(null);
  const [flowsByWsKey, setFlowsByWsKey] = useState<Record<string, FlowRecord[]>>({});
  const flowsByWsKeyRef = useRef<Record<string, FlowRecord[]>>(flowsByWsKey);
  flowsByWsKeyRef.current = flowsByWsKey;

  // 统一同步写入 ref 与 state，杜绝并发 refresh* 与增删项目互相覆盖或复活已删会话
  const commitWorkspaceItems = useCallback(
    (
      updater:
        | HostWorkspaceItem[]
        | ((prev: HostWorkspaceItem[]) => HostWorkspaceItem[])
    ): HostWorkspaceItem[] => {
      const next =
        typeof updater === "function"
          ? updater(workspaceItemsRef.current)
          : updater;
      workspaceItemsRef.current = next;
      setWorkspaceItems(next);
      return next;
    },
    []
  );

  const commitFlowsByWsKey = useCallback(
    (
      updater:
        | Record<string, FlowRecord[]>
        | ((prev: Record<string, FlowRecord[]>) => Record<string, FlowRecord[]>)
    ): Record<string, FlowRecord[]> => {
      const next =
        typeof updater === "function"
          ? updater(flowsByWsKeyRef.current)
          : updater;
      flowsByWsKeyRef.current = next;
      setFlowsByWsKey(next);
      return next;
    },
    []
  );
  const [flowOverviews, setFlowOverviews] = useState<FlowOverview[]>([]);
  const [overviewsLoading, setOverviewsLoading] = useState(false);
  const [activeFlowId, setActiveFlowId] = useState<string | null>(null);
  const [approvals, setApprovals] = useState<ApprovalRecord[]>([]);
  const [federatedPendingCount, setFederatedPendingCount] = useState<number>(0);
  const approvalsReqSeqRef = useRef(0);
  const pendingCountByHostRef = useRef<Map<HostId, number>>(new Map());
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

  // Project Modals（支持选择目标主机：本机调系统目录选择器，远端调 RemotePathPickerModal）
  const [wsModalOpen, setWsModalOpen] = useState(false);
  const [newWsHostId, setNewWsHostId] = useState<HostId>(LOCAL_HOST_ID);
  const [configWsTarget, setConfigWsTarget] = useState<HostWorkspaceItem | null>(null);
  const [configWsInitialTab, setConfigWsInitialTab] =
    useState<WorkspaceConfigTab>("general");
  // 项目 Worktree 配置保存后递增，促使新建会话选择器实时刷新配置摘要与模板预览
  const [worktreeConfigRevision, setWorktreeConfigRevision] = useState(0);
  const [newWsName, setNewWsName] = useState("");
  const [newWsPath, setNewWsPath] = useState("");

  // New Session Modal (v4.0 动态解析 inputs Schema + 会话级 Worktree 选择)
  const [newSessionTarget, setNewSessionTarget] = useState<{
    hostId: HostId;
    workspaceId: string;
  } | null>(null);
  const newSessionWsId = newSessionTarget?.workspaceId ?? null;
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
    (
      hostId: HostId,
      ws: WorkspaceRecord,
      initialTab: WorkspaceConfigTab = "general"
    ) => {
      setConfigWsInitialTab(initialTab);
      setConfigWsTarget({ hostId, workspace: ws });
    },
    []
  );

  // Delete Session Confirmation Modal
  const [deleteFlowTarget, setDeleteFlowTarget] = useState<{
    hostId: HostId;
    workspaceId: string;
    flow: FlowRecord;
  } | null>(null);
  // 删除运行中/未结束工作流会话时的二次确认勾选状态
  const [deleteFlowAcknowledged, setDeleteFlowAcknowledged] = useState(false);

  // Delete Project Confirmation Modal
  const [deleteWsTarget, setDeleteWsTarget] = useState<HostWorkspaceItem | null>(null);
  const [deleteWsAcknowledged, setDeleteWsAcknowledged] = useState(false);
  const [deletingWorkspace, setDeletingWorkspace] = useState(false);

  const openAddProjectModal = useCallback((hostId: HostId = LOCAL_HOST_ID) => {
    setNewWsHostId(hostId);
    setWsModalOpen(true);
  }, []);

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
          openSettings("remote");
          break;
        case "menu:toggle-theme":
          setMode(resolvedModeRef.current === "dark" ? "light" : "dark");
          break;
        case "menu:add-workspace":
          openAddProjectModal(LOCAL_HOST_ID);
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
          // 已切换为单窗口多机架构，忽略旧多窗口命令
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
    [openAddProjectModal, openSettings, runWithStudioGuard, setMode, toggleSidebar]
  );

  // 本机视图仍消费本机切片（跨机联邦总览将在 Task 13 落地）
  const localWorkspaces = useMemo(
    () => workspaceItems.filter((x) => x.hostId === LOCAL_HOST_ID).map((x) => x.workspace),
    [workspaceItems]
  );
  const localFlowsByWorkspace = useMemo(() => {
    const out: Record<string, FlowRecord[]> = {};
    const prefix = `${LOCAL_HOST_ID}::`;
    for (const [key, list] of Object.entries(flowsByWsKey)) {
      if (key.startsWith(prefix)) {
        out[key.slice(prefix.length)] = list;
      }
    }
    return out;
  }, [flowsByWsKey]);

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

  // 删除会话弹窗的运行态判定（仅本机会话匹配本机 overview，防止跨机同名 flowId 误报）
  const deleteFlowOverview =
    deleteFlowTarget && deleteFlowTarget.hostId === LOCAL_HOST_ID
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

  // 删除项目弹窗的会话统计与运行态判定（按 hostId + workspaceId 精确索引）
  const deleteWsFlows = deleteWsTarget
    ? flowsByWsKey[makeWsKey(deleteWsTarget.hostId, deleteWsTarget.workspace.id)] ?? []
    : [];
  // 普通对话会话仅在编排会话正在生成时计入运行中，且不计入未完成工作流统计
  const deleteWsRunningCount = deleteWsFlows.filter((f) => {
    const ov =
      deleteWsTarget?.hostId === LOCAL_HOST_ID ? overviewByFlowId.get(f.flow_id) : undefined;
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

  const refreshAllProjectFlows = useCallback(
    async (items: HostWorkspaceItem[]) => {
      const entries = await Promise.all(
        items.map(async ({ hostId, workspace }) => {
          const wsKey = makeWsKey(hostId, workspace.id);
          try {
            const list = await api.forHost(hostId).listFlows(workspace.id);
            return [wsKey, sortFlowsByUpdatedDesc(list)] as const;
          } catch {
            // 瞬时请求失败或远端离线时返回 null，保留已加载旧列表避免误清空会话
            return [wsKey, null] as const;
          }
        })
      );
      // 基于 ref 同步增量合并本次查询结果，杜绝 React 19 自动批处理下 updater 副作用导致返回空对象
      return commitFlowsByWsKey((prev) => {
        const nextMap: Record<string, FlowRecord[]> = { ...prev };
        for (const [wsKey, list] of entries) {
          if (list !== null) {
            nextMap[wsKey] = list;
          } else if (!(wsKey in nextMap)) {
            nextMap[wsKey] = [];
          }
        }
        return nextMap;
      });
    },
    [commitFlowsByWsKey, sortFlowsByUpdatedDesc]
  );

  const refreshHostFlows = useCallback(
    async (hostId: HostId, hostWorkspaces: WorkspaceRecord[]) => {
      const entries = await Promise.all(
        hostWorkspaces.map(async (ws) => {
          const wsKey = makeWsKey(hostId, ws.id);
          try {
            const list = await api.forHost(hostId).listFlows(ws.id);
            return [wsKey, sortFlowsByUpdatedDesc(list)] as const;
          } catch {
            return [wsKey, null] as const;
          }
        })
      );
      const validKeys = new Set(entries.map(([k]) => k));
      const prefix = `${hostId}::`;
      commitFlowsByWsKey((prev) => {
        const nextMap: Record<string, FlowRecord[]> = {};
        for (const [k, v] of Object.entries(prev)) {
          if (!k.startsWith(prefix) || validKeys.has(k)) {
            nextMap[k] = v;
          }
        }
        for (const [k, list] of entries) {
          if (list !== null) {
            nextMap[k] = list;
          } else if (!nextMap[k]) {
            nextMap[k] = [];
          }
        }
        return nextMap;
      });
    },
    [commitFlowsByWsKey, sortFlowsByUpdatedDesc]
  );

  const refreshFederatedApprovals = useCallback(async () => {
    const seq = ++approvalsReqSeqRef.current;
    try {
      const fed = await api.federated.listApprovals();
      if (seq !== approvalsReqSeqRef.current) return null;
      const failedHosts = new Set(fed.host_errors.map((e) => e.host_id));
      const nextCounts = new Map<HostId, number>();
      // 保留瞬时报错主机的旧计数，避免网络抖动导致侧栏待审红点闪烁骤降
      for (const [hid, count] of pendingCountByHostRef.current.entries()) {
        if (failedHosts.has(hid)) {
          nextCounts.set(hid, count);
        }
      }
      const localApprovals: ApprovalRecord[] = [];
      for (const tagged of fed.items) {
        if (tagged.host_id === LOCAL_HOST_ID) {
          localApprovals.push(tagged.item);
        }
        if (tagged.item.status === "pending") {
          nextCounts.set(tagged.host_id, (nextCounts.get(tagged.host_id) ?? 0) + 1);
        }
      }
      pendingCountByHostRef.current = nextCounts;
      let total = 0;
      for (const c of nextCounts.values()) total += c;
      setFederatedPendingCount(total);
      if (!failedHosts.has(LOCAL_HOST_ID)) {
        setApprovals(localApprovals);
      }
      return localApprovals;
    } catch {
      return null;
    }
  }, []);

  const refreshProjectFlows = useCallback(
    async (hostId: HostId, wsId: string) => {
      const hostApi = api.forHost(hostId);
      const fl = await hostApi.listFlows(wsId);
      const sorted = sortFlowsByUpdatedDesc(fl);
      commitFlowsByWsKey((prev) => ({ ...prev, [makeWsKey(hostId, wsId)]: sorted }));
      if (hostId === LOCAL_HOST_ID) {
        void refreshFederatedApprovals();
      }
      return sorted;
    },
    [commitFlowsByWsKey, sortFlowsByUpdatedDesc, refreshFederatedApprovals]
  );

  const refreshWorkspacesForHost = useCallback(
    async (hostId: HostId) => {
      try {
        const wsList = await api.forHost(hostId).listWorkspaces();
        commitWorkspaceItems((prev) => [
          ...prev.filter((item) => item.hostId !== hostId),
          ...wsList.map((workspace) => ({ hostId, workspace })),
        ]);
        await refreshHostFlows(hostId, wsList);
        return wsList;
      } catch {
        return null;
      }
    },
    [commitWorkspaceItems, refreshHostFlows]
  );

  const refreshFederatedWorkspaces = useCallback(async () => {
    const fed = await api.federated.listWorkspaces();
    const items: HostWorkspaceItem[] = fed.items.map((tagged) => ({
      hostId: tagged.host_id,
      workspace: tagged.item,
    }));
    // 若某台远端瞬时出错，基于 ref 同步保留其既有项目列表以免侧栏闪烁清空
    const failedHosts = new Set(fed.host_errors.map((e) => e.host_id));
    const merged = commitWorkspaceItems((prev) => [
      ...items,
      ...prev.filter((p) => failedHosts.has(p.hostId)),
    ]);
    const flowsMap = await refreshAllProjectFlows(merged);
    return { items: merged, flowsMap };
  }, [commitWorkspaceItems, refreshAllProjectFlows]);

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

  const activeWsRef = useRef<{ hostId: HostId; workspaceId: string | null }>({
    hostId: LOCAL_HOST_ID,
    workspaceId: null,
  });
  activeWsRef.current = { hostId: activeHostId, workspaceId: activeWsId };

  const loadBootstrap = useCallback(async () => {
    const uiSlotsSeq = ++pluginSlotsReqSeqRef.current;
    try {
      const [fedWs, , cat, mkts, rtConfigs, plgs, ags, sks, mcps, uiSlots] = await Promise.all([
        api.federated.listWorkspaces(),
        refreshFederatedApprovals(),
        api.assetMarketCatalog(""),
        api.marketSearch(""),
        api.listRuntimeConfigs(),
        api.listPlugins(),
        api.listAgents(),
        api.listSharedSkills(),
        api.listSharedMcps(),
        api.listPluginUiSlots().catch(() => null),
        refreshHostInventory().catch(() => null),
      ]);
      const items: HostWorkspaceItem[] = fedWs.items.map((tagged) => ({
        hostId: tagged.host_id,
        workspace: tagged.item,
      }));
      commitWorkspaceItems(items);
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

      const flowsMap = await refreshAllProjectFlows(items);
      void refreshFlowOverviews();

      if (items.length === 0) {
        try {
          if (!window.localStorage.getItem(ONBOARDING_DISMISSED_KEY)) {
            setOnboardingOpen(true);
          }
        } catch {
          // ignore storage errors
        }
      }

      const firstItem = items[0] ?? null;
      if (firstItem) {
        const curSel = activeWsRef.current;
        const keepCurrent =
          curSel.workspaceId !== null &&
          items.some((x) => x.hostId === curSel.hostId && x.workspace.id === curSel.workspaceId);
        const chosen = keepCurrent
          ? { hostId: curSel.hostId, workspaceId: curSel.workspaceId! }
          : { hostId: firstItem.hostId, workspaceId: firstItem.workspace.id };
        const chosenKey = makeWsKey(chosen.hostId, chosen.workspaceId);
        setActiveHostId(chosen.hostId);
        setActiveWsId(chosen.workspaceId);
        setActiveFlowId((prevFlow) => {
          if (prevFlow) {
            const existsInChosen = (flowsMap[chosenKey] ?? []).some(
              (f) => f.flow_id === prevFlow
            );
            if (existsInChosen) return prevFlow;
            const hostPrefix = `${chosen.hostId}::`;
            const existsInSameHost = Object.entries(flowsMap).some(
              ([k, list]) =>
                k.startsWith(hostPrefix) && list.some((f) => f.flow_id === prevFlow)
            );
            if (existsInSameHost) return prevFlow;
          }
          const firstActive =
            (flowsMap[chosenKey] ?? []).find((f) => f.status !== "archived") ??
            (flowsMap[chosenKey] ?? [])[0] ??
            null;
          return firstActive?.flow_id ?? null;
        });
      }

      if (rtConfigs.length === 0 || rtConfigs.every((r) => !r.last_scanned_at)) {
        void api
          .scanLocalRuntimes()
          .then(setRuntimeConfigs)
          .catch(() => {});
      }
    } catch (e) {
      toast.err(String(e));
    }
  }, [commitWorkspaceItems, refreshAllProjectFlows, refreshFlowOverviews]);

  // 首帧获取本机窗口上下文并挂载全局菜单、快捷键与关闭护栏
  useEffect(() => {
    let active = true;
    const cleanups: Array<() => void> = [];

    void (async () => {
      try {
        const ctx = await api.getWindowContext();
        if (!active) return;
        setWindowContext(ctx);
        if (ctx.host_info?.os) {
          setPlatformOSOverride(ctx.host_info.os);
        }
        document.title = "ZeroFlow";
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

  // 本机主窗口就绪后，拉取多机联邦工作区并统一经由 hostStore 的 subscribeHostEvent 订阅事件
  // （严禁再直接订阅旧的 zeroflow://agent-delta 等本机事件名，杜绝双倍追加！）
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
    // 远端主机刚建立连接或重连恢复时，自动同步该主机项目与会话树
    const prevPhaseByHost = new Map<HostId, string>();
    for (const [hid, st] of Object.entries(getHostStoreSnapshot().statuses)) {
      prevPhaseByHost.set(hid, st.phase);
    }

    cleanups.push(
      subscribeHostEvent<{
        title: string;
        summary: string;
        flow_id: string;
      }>("zeroflow://notification", (envelope) => {
        if (!active) return;
        const msg = envelope.payload;
        if (!msg) return;
        const prefix =
          envelope.host_id !== LOCAL_HOST_ID ? `[${envelope.host_id}] ` : "";
        toast.warn(`${prefix}${msg.flow_id} · ${msg.title} — ${msg.summary}`);
        void refreshFederatedApprovals();
      })
    );

    cleanups.push(
      subscribeHostEvent<string>("zeroflow://approval-updated", (envelope) => {
        if (!active) return;
        void refreshFederatedApprovals();
        if (envelope.host_id === LOCAL_HOST_ID) {
          void refreshFlowOverviews();
        }
      })
    );

    cleanups.push(
      subscribeHostEvent<RuntimeOptionsUpdatedPayload>(
        "zeroflow://runtime-options-updated",
        (envelope) => {
          if (!active || !envelope.payload) return;
          const hostId = envelope.host_id?.trim();
          if (!hostId) return;
          handleRuntimeOptionsUpdatedEvent(envelope.payload, hostId);
        }
      )
    );

    cleanups.push(
      subscribeHostEvent<RuntimePermissionEventPayload>(
        "zeroflow://permission-event",
        (envelope) => {
          if (!active || !envelope.payload) return;
          const hostId = envelope.host_id?.trim();
          if (!hostId) return;
          handleRuntimePermissionEvent(envelope.payload, hostId);
        }
      )
    );

    cleanups.push(
      subscribeHostEvent<string>("zeroflow://flow-updated", (envelope) => {
        if (!active) return;
        const targetHost = envelope.host_id;
        if (targetHost === "*") {
          void refreshFederatedWorkspaces();
          void refreshFlowOverviews();
          return;
        }
        void refreshWorkspacesForHost(targetHost);
        if (targetHost === LOCAL_HOST_ID) {
          void refreshFlowOverviews();
        }
      })
    );

    // 订阅 Worktree 变更与 Setup 更新事件（统一走单实例 host-event 信封，实时同步侧栏分支微标）
    cleanups.push(
      subscribeHostEvent("zeroflow://worktree-updated", (envelope) => {
        if (!active) return;
        const targetHost = envelope.host_id;
        if (targetHost === "*") {
          void refreshFederatedWorkspaces();
          void refreshFlowOverviews();
          return;
        }
        void refreshWorkspacesForHost(targetHost);
        if (targetHost === LOCAL_HOST_ID) {
          void refreshFlowOverviews();
        }
      })
    );

    cleanups.push(
      subscribeHostEvent("zeroflow://worktree-setup-updated", (envelope) => {
        if (!active) return;
        const targetHost = envelope.host_id;
        if (targetHost === "*") {
          void refreshFederatedWorkspaces();
          return;
        }
        void refreshWorkspacesForHost(targetHost);
      })
    );

    // 顶层全局订阅流式增量：按 env.host_id 分组批处理，彻底隔离多机同名 flowId 且防止本机双倍追加
    const pendingDeltasByHost = new Map<HostId, AgentStreamDeltaPayload[]>();
    let deltaRafId: number | null = null;
    const cancelDeltaFrame = () => {
      if (deltaRafId !== null) {
        cancelAnimationFrame(deltaRafId);
        deltaRafId = null;
      }
      pendingDeltasByHost.clear();
    };
    cleanups.push(cancelDeltaFrame);
    cleanups.push(
      subscribeHostEvent<AgentStreamDeltaPayload>("zeroflow://agent-delta", (envelope) => {
        if (!active || !envelope.payload) return;
        const hostId = envelope.host_id?.trim();
        // 严格禁止异常空 host_id 静默回退至 "local"，避免跨机事件混入本机流式缓存
        if (!hostId) {
          console.warn("[App] 忽略缺少 host_id 的 zeroflow://agent-delta 事件信封");
          return;
        }
        const bucket = pendingDeltasByHost.get(hostId);
        if (bucket) {
          bucket.push(envelope.payload);
        } else {
          pendingDeltasByHost.set(hostId, [envelope.payload]);
        }
        if (deltaRafId === null) {
          deltaRafId = requestAnimationFrame(() => {
            deltaRafId = null;
            if (!active) return;
            const snapshotEntries = Array.from(pendingDeltasByHost.entries());
            pendingDeltasByHost.clear();
            for (const [entryHostId, batch] of snapshotEntries) {
              if (batch.length === 0) continue;
              const botBatch = batch.filter((d) => d.flow_id?.startsWith("bot:"));
              const flowBatch = batch.filter((d) => !d.flow_id?.startsWith("bot:"));
              if (botBatch.length > 0) {
                ingestBotDeltaBatch(botBatch, entryHostId);
              }
              if (flowBatch.length > 0) {
                ingestAgentDeltaBatch(flowBatch, entryHostId);
              }
            }
          });
        }
      })
    );

    // 远端主机连接或重连恢复时同步项目与联邦待审数；退出 connected 时立即清理离线主机待审缓存
    cleanups.push(
      subscribeHostEvent<HostStatusSnapshot>("zeroflow://host-status", (envelope) => {
        if (!active) return;
        const st = envelope.payload;
        if (!st || typeof st.phase !== "string") return;
        const hid = st.host_id || envelope.host_id;
        if (!hid || hid === LOCAL_HOST_ID) return;
        const prevPhase = prevPhaseByHost.get(hid);
        prevPhaseByHost.set(hid, st.phase);
        if (st.phase === "connected" && prevPhase !== "connected") {
          void refreshWorkspacesForHost(hid);
          void refreshFederatedApprovals();
        } else if (prevPhase === "connected" && st.phase !== "connected") {
          pendingCountByHostRef.current.delete(hid);
          let total = 0;
          for (const c of pendingCountByHostRef.current.values()) total += c;
          setFederatedPendingCount(total);
          void refreshFederatedApprovals();
        }
      })
    );

    // 远端事件流发生滞后丢包后，全量重新同步工作区、流程与联邦待审数
    cleanups.push(
      subscribeHostEvent("zeroflow://host-sync-needed", () => {
        if (!active) return;
        void refreshFederatedWorkspaces();
        void refreshFederatedApprovals();
      })
    );

    // 响应 CLI 启动参数（--remote-ssh / --remote-wsl / --pair）推送的聚焦与报错事件
    const handledCliEventKeys = new Set<string>();
    const dedupeTimers = new Set<number>();
    cleanups.push(() => {
      for (const id of dedupeTimers) window.clearTimeout(id);
      dedupeTimers.clear();
      handledCliEventKeys.clear();
    });
    const rememberCliKey = (key: string): boolean => {
      if (handledCliEventKeys.has(key)) return false;
      handledCliEventKeys.add(key);
      // 仅在短窗口内去重，防止实时推送与冷启动队列回放撞车造成重复 Toast
      const timerId = window.setTimeout(() => {
        dedupeTimers.delete(timerId);
        handledCliEventKeys.delete(key);
      }, 3000);
      dedupeTimers.add(timerId);
      return true;
    };
    const handleFocusHostEnvelope = (envelope: HostEventEnvelope<{ host_id?: string }>) => {
      if (!active) return;
      const targetHostId = envelope.payload?.host_id || envelope.host_id;
      if (!targetHostId || !rememberCliKey(`focus:${targetHostId}`)) return;
      void refreshHostInventory();
      setCollapsedHosts((prev) => ({ ...prev, [targetHostId]: false }));
      if (targetHostId !== LOCAL_HOST_ID) {
        void refreshWorkspacesForHost(targetHostId);
        void refreshFederatedApprovals();
      }
      toast.info(`已聚焦远程主机：${targetHostId}`);
    };
    const handleHostActionErrorEnvelope = (envelope: HostEventEnvelope<{ error?: string }>) => {
      if (!active) return;
      const errMsg = envelope.payload?.error;
      if (!errMsg || !rememberCliKey(`err:${errMsg}`)) return;
      toast.err(`远程连接操作失败：${errMsg}`);
    };

    cleanups.push(
      subscribeHostEvent<{ host_id?: string }>("zeroflow://focus-host", handleFocusHostEnvelope)
    );

    cleanups.push(
      subscribeHostEvent<{ error?: string }>(
        "zeroflow://host-action-error",
        handleHostActionErrorEnvelope
      )
    );

    // 显式等待底层 Tauri 监听注册完毕后单次 drain 至模块级缓冲，StrictMode 二次挂载可直接消费
    const flushBufferedCliEvents = () => {
      if (!active || bufferedCliEvents.length === 0) return;
      const pending = bufferedCliEvents;
      bufferedCliEvents = [];
      for (const env of pending) {
        if (env.event === "zeroflow://focus-host") {
          handleFocusHostEnvelope(env as HostEventEnvelope<{ host_id?: string }>);
        } else if (env.event === "zeroflow://host-action-error") {
          handleHostActionErrorEnvelope(env as HostEventEnvelope<{ error?: string }>);
        }
      }
    };
    flushBufferedCliEvents();
    if (pendingCliDrainPromise === null) {
      pendingCliDrainPromise = (async () => {
        try {
          await waitForHostEventListenerReady();
          const pending = await api.hosts.drainPendingCliEvents();
          if (pending.length > 0) {
            bufferedCliEvents.push(...pending);
          }
        } catch {
          // 忽略冷启动事件队列拉取异常，不阻断主界面加载
        }
      })();
    }
    void pendingCliDrainPromise.then(() => {
      flushBufferedCliEvents();
    });

    cleanups.push(
      subscribeHostEvent<{ bot_id?: string; session_scope?: string }>(
        "zeroflow://bot-messages-updated",
        (envelope) => {
          if (!active || !envelope.payload?.bot_id) return;
          const hostId = envelope.host_id?.trim();
          if (!hostId) return;
          void hydrateBotMessages(
            envelope.payload.bot_id,
            true,
            envelope.payload.session_scope,
            hostId
          );
          void hydrateBotScopes(envelope.payload.bot_id, hostId);
        }
      )
    );

    cleanups.push(
      subscribeHostEvent<RoomUpdatedEventPayload>(
        "zeroflow://room-messages-updated",
        (envelope) => {
          if (!active) return;
          if (envelope.host_id !== LOCAL_HOST_ID) return;
          ingestRoomUpdatedEvent(envelope.payload ?? {});
        }
      )
    );

    cleanups.push(
      subscribeHostEvent<RoomStreamDeltaPayload>(
        "zeroflow://room-stream-delta",
        (envelope) => {
          if (!active || !envelope.payload?.room_id || !envelope.payload?.bot_id) return;
          if (envelope.host_id !== LOCAL_HOST_ID) return;
          ingestRoomStreamDelta(envelope.payload);
        }
      )
    );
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

    // 统一经 hostStore 订阅本机插件变更事件，实时同步侧栏与底部状态栏插件 UI 插槽
    cleanups.push(
      subscribeHostEvent("zeroflow://plugins-changed", (envelope) => {
        if (!active || envelope.host_id !== LOCAL_HOST_ID) return;
        void refreshPluginUiSlots();
      })
    );

    // 任一主机工作区增删后按 hostId 同步刷新侧栏项目树与当前选中项
    cleanups.push(
      subscribeHostEvent<string>("zeroflow://workspace-updated", (envelope) => {
        if (!active) return;
        const targetHost = envelope.host_id;
        void (async () => {
          try {
            if (targetHost === LOCAL_HOST_ID) {
              const wsList = await refreshWorkspacesForHost(LOCAL_HOST_ID);
              if (!active || !wsList) return;
              void refreshFlowOverviews();
              void refreshFederatedApprovals();
            } else {
              await refreshFederatedWorkspaces();
              void refreshFederatedApprovals();
            }
          } catch {
            // 忽略事件驱动的刷新失败，避免打断当前界面
          }
        })();
      })
    );

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [
    isBackendReady,
    loadBootstrap,
    refreshFederatedApprovals,
    refreshFederatedWorkspaces,
    refreshFlowOverviews,
    refreshPluginUiSlots,
    refreshWorkspacesForHost,
  ]);

  const handleBindProject = async () => {
    if (!newWsName.trim() || !newWsPath.trim()) return;
    const targetHostId = newWsHostId || LOCAL_HOST_ID;
    if (
      targetHostId !== LOCAL_HOST_ID &&
      hostStore.statuses[targetHostId]?.phase !== "connected"
    ) {
      toast.warn("目标远端主机当前未连接，请先连接后再添加项目");
      return;
    }
    try {
      const ws = await api.forHost(targetHostId).registerWorkspace(newWsName.trim(), newWsPath.trim());
      commitWorkspaceItems((prev) => [
        { hostId: targetHostId, workspace: ws },
        ...prev.filter((item) => !(item.hostId === targetHostId && item.workspace.id === ws.id)),
      ]);
      setActiveHostId(targetHostId);
      setActiveWsId(ws.id);
      setCollapsedHosts((prev) => ({ ...prev, [targetHostId]: false }));
      await refreshProjectFlows(targetHostId, ws.id);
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
    targetHostId: HostId = LOCAL_HOST_ID,
    worktree?: SessionWorktreeLaunchOption | null
  ) => {
    const created = await api
      .forHost(targetHostId)
      .startFlow(targetWsId, yamlStr, inputs, flowId, worktree ?? null);
    await refreshProjectFlows(targetHostId, targetWsId);
    if (targetHostId === LOCAL_HOST_ID) {
      void refreshFlowOverviews();
    }
    setActiveHostId(targetHostId);
    setActiveWsId(targetWsId);
    setActiveFlowId(created.flow_id);
    setCollapsedHosts((prev) => ({ ...prev, [targetHostId]: false }));
    setCollapsedProjects((prev) => ({ ...prev, [makeWsKey(targetHostId, targetWsId)]: false }));
    setTab("flow");
  };

  const handleStartFromMarket = async (
    targetWsId: string,
    marketId: string,
    version: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    orchestrationModeOverride?: string,
    targetHostId: HostId = LOCAL_HOST_ID,
    worktree?: SessionWorktreeLaunchOption | null
  ) => {
    const rawYaml = await api.marketGetYaml(marketId, version);
    const yamlStr = applyOrchestrationModeOverride(rawYaml, orchestrationModeOverride);
    await handleStartFromYaml(
      targetWsId,
      yamlStr,
      inputs,
      flowId,
      targetHostId,
      worktree ?? null
    );
  };

  const openNewSessionModal = (
    hostId: HostId,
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
      setNewSessionTarget({ hostId, workspaceId: wsId });
    });
  };

  const handleCreateSession = async () => {
    if (!newSessionTarget) return;
    const { hostId: targetHostId, workspaceId: targetWsId } = newSessionTarget;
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
        targetWsId,
        chosenEntry.id,
        chosenEntry.version,
        inputs,
        customFlowId.trim() || undefined,
        newSessionOrchMode || undefined,
        targetHostId,
        worktreeOption
      );
      setNewSessionTarget(null);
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

  // 创建非工作流模式的普通对话会话：严格按目标 hostId 创建并支持可选 Worktree 隔离目录
  const handleCreatePlainChat = async (
    hostId: HostId,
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
      const created = await api
        .forHost(hostId)
        .startPlainChat(wsId, undefined, undefined, worktreeOption ?? null);
      await refreshProjectFlows(hostId, wsId);
      if (hostId === LOCAL_HOST_ID) {
        void refreshFlowOverviews();
      }
      setActiveHostId(hostId);
      setActiveWsId(wsId);
      setActiveFlowId(created.flow_id);
      setCollapsedHosts((prev) => ({ ...prev, [hostId]: false }));
      setCollapsedProjects((prev) => ({ ...prev, [makeWsKey(hostId, wsId)]: false }));
      setTab("flow");
      setNewSessionTarget(null);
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
      hostId: HostId,
      wsId: string,
      flow: FlowRecord,
      actionLabel: "归档" | "删除",
      latestProjectFlows: FlowRecord[]
    ) => {
      if (hostId !== LOCAL_HOST_ID) return;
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

  const handleToggleArchiveSession = async (
    hostId: HostId,
    wsId: string,
    flow: FlowRecord
  ) => {
    const hostApi = api.forHost(hostId);
    try {
      const archiving = flow.status !== "archived";
      if (archiving) {
        await hostApi.archiveFlow(wsId, flow.flow_id);
        toast.ok("已归档会话");
      } else {
        await hostApi.unarchiveFlow(wsId, flow.flow_id);
        toast.ok("已取消归档");
      }
      const updated = await refreshProjectFlows(hostId, wsId);
      if (archiving) {
        promptWorktreeCleanupAfterSessionAction(hostId, wsId, flow, "归档", updated);
      }
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleConfirmDeleteSession = async () => {
    if (!deleteFlowTarget) return;
    // 运行中/未结束的工作流会话必须勾选二次确认后才可删除
    if (deleteFlowNeedsAck && !deleteFlowAcknowledged) return;
    const { hostId, workspaceId, flow } = deleteFlowTarget;
    try {
      await api.forHost(hostId).deleteFlow(workspaceId, flow.flow_id);
      clearFlowSession(makeFlowSessionKey(hostId, flow.flow_id));
      const updated = await refreshProjectFlows(hostId, workspaceId);
      if (activeHostId === hostId && activeFlowId === flow.flow_id) {
        const nextFlow = updated.find((f) => f.status !== "archived") ?? updated[0] ?? null;
        setActiveFlowId(nextFlow?.flow_id ?? null);
      }
      closeDeleteFlowModal();
      toast.ok("已删除会话");
      promptWorktreeCleanupAfterSessionAction(hostId, workspaceId, flow, "删除", updated);
    } catch (e) {
      toast.err(String(e));
      closeDeleteFlowModal();
    }
  };

  const handleConfirmDeleteWorkspace = async () => {
    if (!deleteWsTarget || !deleteWsAcknowledged || deletingWorkspace) return;
    const { hostId, workspace: target } = deleteWsTarget;
    const targetWsKey = makeWsKey(hostId, target.id);
    setDeletingWorkspace(true);
    try {
      await api.forHost(hostId).deleteWorkspace(target.id);
      const removedFlowIds = new Set(
        (flowsByWsKeyRef.current[targetWsKey] ?? []).map((f) => f.flow_id)
      );
      for (const fid of removedFlowIds) {
        clearFlowSession(makeFlowSessionKey(hostId, fid));
      }
      const remaining = commitWorkspaceItems((prev) =>
        prev.filter((item) => !(item.hostId === hostId && item.workspace.id === target.id))
      );
      commitFlowsByWsKey((prev) => {
        const next = { ...prev };
        delete next[targetWsKey];
        return next;
      });
      if (hostId === LOCAL_HOST_ID) {
        setFlowOverviews((prev) => prev.filter((o) => o.workspace_id !== target.id));
        setApprovals((prev) => prev.filter((a) => !removedFlowIds.has(a.flow_id)));
      }
      setCollapsedProjects((prev) => {
        const next = { ...prev };
        delete next[targetWsKey];
        return next;
      });
      setExpandedMoreProjects((prev) => {
        const next = { ...prev };
        delete next[targetWsKey];
        return next;
      });
      if (newSessionTarget?.hostId === hostId && newSessionTarget.workspaceId === target.id) {
        setNewSessionTarget(null);
      }
      if (configWsTarget?.hostId === hostId && configWsTarget.workspace.id === target.id) {
        setConfigWsTarget(null);
      }

      if (activeHostId === hostId && activeWsId === target.id) {
        const nextItem = remaining[0] ?? null;
        if (nextItem) {
          let nextFlowId: string | null = null;
          try {
            const list = await api.forHost(nextItem.hostId).listFlows(nextItem.workspace.id);
            const sorted = sortFlowsByUpdatedDesc(list);
            commitFlowsByWsKey((prev) => ({
              ...prev,
              [makeWsKey(nextItem.hostId, nextItem.workspace.id)]: sorted,
            }));
            const firstActive = sorted.find((f) => f.status !== "archived") ?? sorted[0] ?? null;
            nextFlowId = firstActive?.flow_id ?? null;
          } catch {
            nextFlowId = null;
          }
          setActiveHostId(nextItem.hostId);
          setActiveWsId(nextItem.workspace.id);
          setActiveFlowId(nextFlowId);
        } else {
          setActiveHostId(LOCAL_HOST_ID);
          setActiveWsId(null);
          setActiveFlowId(null);
        }
      } else if (activeHostId === hostId && activeFlowId && removedFlowIds.has(activeFlowId)) {
        setActiveFlowId(null);
      }

      closeDeleteWsModal();
      toast.ok(`已删除项目「${target.name}」`);
      if (hostId === LOCAL_HOST_ID) {
        void refreshFlowOverviews();
      }
      void refreshFederatedApprovals();
    } catch (e) {
      toast.err(String(e));
      closeDeleteWsModal();
    } finally {
      setDeletingWorkspace(false);
    }
  };

  const pendingCount = federatedPendingCount;
  const activeWsItem =
    workspaceItems.find(
      (item) => item.hostId === activeHostId && item.workspace.id === activeWsId
    ) ?? null;
  const activeWs = activeWsItem?.workspace ?? null;
  const newSessionWsItem = newSessionTarget
    ? workspaceItems.find(
        (item) =>
          item.hostId === newSessionTarget.hostId &&
          item.workspace.id === newSessionTarget.workspaceId
      ) ?? null
    : null;
  const newSessionWs = newSessionWsItem?.workspace ?? null;

  const activeFlow = useMemo(() => {
    if (!activeFlowId) return null;
    if (activeWsId) {
      const hit = (flowsByWsKey[makeWsKey(activeHostId, activeWsId)] ?? []).find(
        (f) => f.flow_id === activeFlowId
      );
      if (hit) return hit;
    }
    // 仅在当前 activeHostId 内兜底查找所属会话，绝不跨机串到其他主机同名 flowId
    const hostPrefix = `${activeHostId}::`;
    for (const [key, list] of Object.entries(flowsByWsKey)) {
      if (!key.startsWith(hostPrefix)) continue;
      const hit = list.find((f) => f.flow_id === activeFlowId);
      if (hit) return hit;
    }
    return null;
  }, [activeHostId, activeWsId, activeFlowId, flowsByWsKey]);
  const effectiveFlowHostId = activeHostId;
  const effectiveFlowWsId = activeFlow?.workspace_id ?? activeWsId;
  const effectiveFlowWorkspace =
    workspaceItems.find(
      (item) => item.hostId === effectiveFlowHostId && item.workspace.id === effectiveFlowWsId
    )?.workspace ?? activeWs;
  const effectiveFlowHostPhase =
    effectiveFlowHostId === LOCAL_HOST_ID
      ? "connected"
      : hostStore.statuses[effectiveFlowHostId]?.phase ?? "disconnected";
  const effectiveFlowRuntimeConfigs =
    effectiveFlowHostId === LOCAL_HOST_ID
      ? runtimeConfigs
      : hostStore.runtimeConfigsByHost[effectiveFlowHostId] ?? EMPTY_HOST_RUNTIMES;
  const effectiveFlowAgents =
    effectiveFlowHostId === LOCAL_HOST_ID ? agents : EMPTY_HOST_AGENTS;

  // 选中或切至在线远端主机时，按需拉取该主机的运行时列表缓存（严禁混用本机缓存映射友好名）
  useEffect(() => {
    if (effectiveFlowHostId === LOCAL_HOST_ID || effectiveFlowHostPhase !== "connected") return;
    if (effectiveFlowHostId in hostStore.runtimeConfigsByHost) return;
    void refreshHostRuntimes(effectiveFlowHostId).catch(() => {});
  }, [effectiveFlowHostId, effectiveFlowHostPhase, hostStore.runtimeConfigsByHost]);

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
          refreshFederatedApprovals(),
          activeWsId
            ? refreshProjectFlows(activeHostId, activeWsId).catch(() => [])
            : Promise.resolve([]),
        ]);
        toast.ok(t("ctx.refreshView"));
      } catch (e) {
        toast.err(String(e));
      }
    })();
  }, [
    activeHostId,
    activeWsId,
    refreshFederatedApprovals,
    refreshFlowOverviews,
    refreshProjectFlows,
    t,
  ]);

  const handleToggleThemeFromContext = useCallback(() => {
    setMode(resolvedModeRef.current === "dark" ? "light" : "dark");
  }, [setMode]);

  const handleConnectHostFromSidebar = useCallback(
    async (hostId: HostId, displayName: string) => {
      const st = hostStore.statuses[hostId] ?? makeDisconnectedHostStatus(hostId);
      setConnectingHostId(hostId);
      try {
        const next =
          st.phase === "error"
            ? await reconnectHostNow(hostId)
            : await connectHost(hostId);
        if (next.phase === "connected") {
          toast.ok(`已连接「${displayName}」`);
          await refreshWorkspacesForHost(hostId);
        } else {
          toast.warn(next.message || `「${displayName}」暂未就绪`);
        }
      } catch (e) {
        toast.err(`连接「${displayName}」失败：${String(e)}`);
      } finally {
        setConnectingHostId(null);
      }
    },
    [hostStore.statuses, refreshWorkspacesForHost]
  );

  const attachProjectContextMenu = (
    e: React.MouseEvent,
    hostId: HostId,
    ws: WorkspaceRecord,
    isCollapsed: boolean,
    inCollapsedSidebar: boolean
  ) => {
    const wsKey = makeWsKey(hostId, ws.id);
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
                setActiveHostId(hostId);
                setActiveWsId(ws.id);
                openNewSessionModal(hostId, ws.id);
              },
            },
            {
              id: "project:new-plain-chat",
              label: "新建普通对话",
              icon: <MessageSquare size={13} strokeWidth={1.5} />,
              onSelect: () => {
                setActiveHostId(hostId);
                setActiveWsId(ws.id);
                // 普通对话无需预选任何配置，直接创建空会话并进入
                runWithStudioGuard(() => void handleCreatePlainChat(hostId, ws.id));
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
                  [wsKey]: !prev[wsKey],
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
              onSelect: () => openWorkspaceConfig(hostId, ws, "general"),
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
                setDeleteWsTarget({ hostId, workspace: ws });
              },
            },
          ],
        },
      ],
    });
  };

  const attachSessionContextMenu = (
    e: React.MouseEvent,
    hostId: HostId,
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
                  setActiveHostId(hostId);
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
                void handleToggleArchiveSession(hostId, ws.id, flow);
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
                setDeleteFlowTarget({ hostId, workspaceId: ws.id, flow });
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

  const hasRemoteHosts = hostStore.hosts.length > 0;
  const newWsTargetHost =
    newWsHostId === LOCAL_HOST_ID
      ? null
      : hostStore.hosts.find((h) => h.id === newWsHostId) ?? null;
  const newWsTargetOnline =
    newWsHostId === LOCAL_HOST_ID ||
    hostStore.statuses[newWsHostId]?.phase === "connected";

  const renderProjectBlock = (hostId: HostId, ws: WorkspaceRecord) => (
    <SidebarProjectBlock
      key={makeWsKey(hostId, ws.id)}
      hostId={hostId}
      workspace={ws}
      hosts={hostStore.hosts}
      activeHostId={activeHostId}
      activeWsId={activeWsId}
      activeFlowId={activeFlowId}
      tab={tab}
      sidebarCollapsed={sidebarCollapsed}
      collapsedProjects={collapsedProjects}
      expandedMoreProjects={expandedMoreProjects}
      flowsByWsKey={flowsByWsKey}
      overviewByFlowId={overviewByFlowId}
      showArchived={showArchived}
      filterNeedle={filterNeedle}
      defaultVisibleSessions={DEFAULT_VISIBLE_SESSIONS}
      makeWsKey={makeWsKey}
      isPlainChatFlow={isPlainChatFlow}
      statusDotClass={statusDotClass}
      formatRelativeTime={formatRelativeTime}
      shortenWorktreeBranch={shortenWorktreeBranch}
      runWithStudioGuard={runWithStudioGuard}
      setActiveHostId={setActiveHostId}
      setActiveWsId={setActiveWsId}
      setActiveFlowId={setActiveFlowId}
      setTab={setTab}
      setCollapsedProjects={setCollapsedProjects}
      setExpandedMoreProjects={setExpandedMoreProjects}
      openNewSessionModal={openNewSessionModal}
      openWorkspaceConfig={openWorkspaceConfig}
      onRequestDeleteWorkspace={(hid, targetWs) => {
        setDeleteWsAcknowledged(false);
        setDeleteWsTarget({ hostId: hid, workspace: targetWs });
      }}
      onToggleArchiveSession={(hid, wsId, flow) => void handleToggleArchiveSession(hid, wsId, flow)}
      onRequestDeleteSession={(hid, wsId, flow) => {
        setDeleteFlowAcknowledged(false);
        setDeleteFlowTarget({ hostId: hid, workspaceId: wsId, flow });
      }}
      attachProjectContextMenu={attachProjectContextMenu}
      attachSessionContextMenu={attachSessionContextMenu}
    />
  );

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
        }`.trim()}
      >
      {/* 全局常驻工作流曲线圆角微弧端头定义 */}
      <FlowEdgeMarkerDefs />

      {/* Windows / Linux 右上角极简悬置窗口控制按钮（无顶部菜单栏） */}
      <WindowControls onMaximizedChange={setWindowMaximized} />

      <ToastHost />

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
                    onClick={() => openAddProjectModal(LOCAL_HOST_ID)}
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
                  aria-label={t("nav.addProject")}
                  onClick={() => openAddProjectModal(LOCAL_HOST_ID)}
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

            {!hasRemoteHosts ? (
              // 未添加任何远端主机时，保持极简平铺布局
              workspaceItems.length === 0 ? (
                !sidebarCollapsed && (
                  <div className="zf-projects-empty">
                    <span>{t("nav.noProjects")}</span>
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => openAddProjectModal(LOCAL_HOST_ID)}
                    >
                      <FolderPlus size={12} /> {t("nav.addProject")}
                    </Button>
                  </div>
                )
              ) : (
                <div className="zf-projects-list">
                  {workspaceItems.map((item) =>
                    renderProjectBlock(item.hostId, item.workspace)
                  )}
                </div>
              )
            ) : sidebarCollapsed ? (
              <div className="zf-projects-list">
                {workspaceItems.map((item) =>
                  renderProjectBlock(item.hostId, item.workspace)
                )}
              </div>
            ) : (
              // 存在远端主机时，按「本机」+ 各远端主机分组展示可折叠主机头
              <SidebarHostGroups
                hosts={hostStore.hosts}
                statuses={hostStore.statuses}
                collapsedHosts={collapsedHosts}
                setCollapsedHosts={setCollapsedHosts}
                localWorkspaces={localWorkspaces}
                workspaceItems={workspaceItems}
                connectingHostId={connectingHostId}
                openAddProjectModal={openAddProjectModal}
                onConnectHost={(hid, hname) => void handleConnectHostFromSidebar(hid, hname)}
                renderProjectBlock={renderProjectBlock}
              />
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
                hostId={LOCAL_HOST_ID}
                slot={slot}
                context={{ workspaceId: activeWsId }}
                refreshKey={pluginSlotsVersion}
              />
            ))}
          </div>
        )}

        {/* 左下角：统一主机枢纽（Kettu 单入口 Popover） + 设置 */}
        <div className="zf-sidebar-footer">
          <HostQuickPopover
            collapsed={sidebarCollapsed}
            localHostInfo={windowContext?.host_info ?? null}
            onAddHost={() => setRemoteModalOpen(true)}
            onManageHosts={() => openSettings("remote")}
          />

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
              workspaces={localWorkspaces}
              marketEntries={sortedMarketEntries}
              runtimeConfigs={runtimeConfigs}
              loading={overviewsLoading}
              onRefresh={async () => {
                await Promise.all([refreshFlowOverviews(), refreshFederatedApprovals()]);
              }}
              onOpenFlow={(wsId, flowId, nodeKey, hostId) => {
                const targetHostId = hostId ?? LOCAL_HOST_ID;
                setActiveHostId(targetHostId);
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                setCollapsedHosts((prev) => ({ ...prev, [targetHostId]: false }));
                setCollapsedProjects((prev) => ({
                  ...prev,
                  [makeWsKey(targetHostId, wsId)]: false,
                }));
                if (nodeKey) setFocusNodeKey(nodeKey);
                setTab("flow");
              }}
              onOpenApprovals={() => {
                setApprovalsReturnToTower(true);
                setTab("approvals");
              }}
              onOpenStudio={() => setTab("studio")}
              onAddWorkspace={() => openAddProjectModal(LOCAL_HOST_ID)}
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
                key={makeFlowSessionKey(effectiveFlowHostId, activeFlowId)}
                leadingSlot={collapsedSidebarExpandBtn}
                hostId={effectiveFlowHostId}
                workspaceId={effectiveFlowWsId}
                flowId={activeFlowId}
                runtimeConfigs={effectiveFlowRuntimeConfigs}
                agents={effectiveFlowAgents}
                sharedMcps={effectiveFlowHostId === LOCAL_HOST_ID ? sharedMcps : []}
                activeWorkspace={effectiveFlowWorkspace}
                focusNodeKey={focusNodeKey}
                onFocusNodeConsumed={() => setFocusNodeKey(null)}
                isVisible={tab === "flow"}
                onOpenApprovals={() => {
                  setApprovalsReturnToTower(true);
                  setTab("approvals");
                }}
                onOpenSettings={() =>
                  openSettings(
                    effectiveFlowHostId === LOCAL_HOST_ID ? "runtimes" : "remote"
                  )
                }
                onOpenRemoteSettings={() => openSettings("remote")}
                onAgentsUpdated={
                  effectiveFlowHostId === LOCAL_HOST_ID ? setAgents : undefined
                }
                onWorktreeChanged={() => {
                  void refreshProjectFlows(effectiveFlowHostId, effectiveFlowWsId);
                  if (effectiveFlowHostId === LOCAL_HOST_ID) {
                    void refreshFlowOverviews();
                  }
                }}
                onFlowForked={(forkedFlow, forkedHostId) => {
                  void (async () => {
                    await refreshProjectFlows(forkedHostId, forkedFlow.workspace_id);
                    if (forkedHostId === LOCAL_HOST_ID) {
                      void refreshFlowOverviews();
                    }
                    setActiveHostId(forkedHostId);
                    setActiveWsId(forkedFlow.workspace_id);
                    setActiveFlowId(forkedFlow.flow_id);
                    setCollapsedHosts((prev) => ({ ...prev, [forkedHostId]: false }));
                    setCollapsedProjects((prev) => ({
                      ...prev,
                      [makeWsKey(forkedHostId, forkedFlow.workspace_id)]: false,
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
                key={makeFlowSessionKey(effectiveFlowHostId, activeFlowId)}
                leadingSlot={collapsedSidebarExpandBtn}
                hostId={effectiveFlowHostId}
                workspaceId={effectiveFlowWsId}
                flowId={activeFlowId}
                flow={activeFlow}
                runtimeConfigs={effectiveFlowRuntimeConfigs}
                activeWorkspace={effectiveFlowWorkspace}
                isVisible={tab === "flow"}
                onOpenSettings={() =>
                  openSettings(
                    effectiveFlowHostId === LOCAL_HOST_ID ? "runtimes" : "remote"
                  )
                }
                onOpenRemoteSettings={() => openSettings("remote")}
                onOpenApprovals={() => runWithStudioGuard(() => setTab("approvals"))}
                onWorktreeChanged={() => {
                  void refreshProjectFlows(effectiveFlowHostId, effectiveFlowWsId);
                  if (effectiveFlowHostId === LOCAL_HOST_ID) {
                    void refreshFlowOverviews();
                  }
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
                {workspaceItems.length === 0 ? (
                  <Card style={{ maxWidth: 440, width: "100%" }} padding="lg">
                    <EmptyState
                      icon={<FolderPlus size={20} strokeWidth={1.5} />}
                      title="添加项目"
                      description="绑定本机或已连接远端主机的代码仓库目录后即可发起工作流会话。"
                      action={
                        <Button
                          variant="primary"
                          size="md"
                          onClick={() => openAddProjectModal(LOCAL_HOST_ID)}
                        >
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
                              onClick={() => openNewSessionModal(activeHostId, activeWs.id)}
                            >
                              <Plus size={14} strokeWidth={1.5} /> 新建会话
                            </Button>
                            <Button
                              variant="secondary"
                              size="md"
                              onClick={() =>
                                runWithStudioGuard(
                                  () => void handleCreatePlainChat(activeHostId, activeWs.id)
                                )
                              }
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
              workspaceId={activeHostId === LOCAL_HOST_ID ? activeWsId : null}
              workspaces={localWorkspaces}
              flowsByWorkspace={localFlowsByWorkspace}
              agents={agents}
              runtimeConfigs={runtimeConfigs}
              approvals={approvals}
              onRefresh={async () => {
                await refreshFederatedApprovals();
                void refreshFlowOverviews();
                if (activeHostId === LOCAL_HOST_ID && activeWsId) {
                  await refreshProjectFlows(LOCAL_HOST_ID, activeWsId);
                }
              }}
              onJumpToFlowNode={(wsId, flowId, nodeKey, hostId) => {
                const targetHostId = hostId ?? LOCAL_HOST_ID;
                setActiveHostId(targetHostId);
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                setCollapsedHosts((prev) => ({ ...prev, [targetHostId]: false }));
                setCollapsedProjects((prev) => ({
                  ...prev,
                  [makeWsKey(targetHostId, wsId)]: false,
                }));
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
              workspaces={localWorkspaces}
              activeWorkspaceId={activeHostId === LOCAL_HOST_ID ? activeWsId : null}
              flowOverviews={flowOverviews}
              runtimeConfigs={runtimeConfigs}
              onOpenUsageSettings={() => openSettings("usage")}
              onStartSessionInWorktree={(wsId, worktreePath, branch) => {
                setActiveHostId(LOCAL_HOST_ID);
                setActiveWsId(wsId);
                openNewSessionModal(LOCAL_HOST_ID, wsId, "workflow", {
                  mode: "existing",
                  existing_path: worktreePath,
                  branch_name: branch,
                });
              }}
              onOpenProjectWorktreeConfig={(ws) =>
                openWorkspaceConfig(LOCAL_HOST_ID, ws, "worktree")
              }
              onJumpToFlowNode={(wsId, flowId, nodeKey, hostId) => {
                const targetHostId = hostId ?? LOCAL_HOST_ID;
                setActiveHostId(targetHostId);
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                setCollapsedHosts((prev) => ({ ...prev, [targetHostId]: false }));
                setCollapsedProjects((prev) => ({
                  ...prev,
                  [makeWsKey(targetHostId, wsId)]: false,
                }));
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
                workspaces={localWorkspaces}
                activeWorkspaceId={activeHostId === LOCAL_HOST_ID ? activeWsId : null}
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
              defaultHostId={activeHostId}
              defaultWorkspaceId={activeWsId}
              isRemote={false}
              remoteLabel={null}
              onRefreshAssets={refreshAllAssetsAndPlugins}
              onInstantiate={async (mid, ver, targetHostId, targetWsId) => {
                const hostId = targetHostId ?? activeHostId;
                const wsId = targetWsId ?? activeWsId;
                if (!wsId) return;
                await handleStartFromMarket(
                  wsId,
                  mid,
                  ver,
                  {},
                  undefined,
                  undefined,
                  hostId
                );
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
                    hostId={LOCAL_HOST_ID}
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

      <AppModals
        hasRemoteHosts={hasRemoteHosts}
        hosts={hostStore.hosts}
        statuses={hostStore.statuses}
        wsModalOpen={wsModalOpen}
        setWsModalOpen={setWsModalOpen}
        newWsHostId={newWsHostId}
        setNewWsHostId={setNewWsHostId}
        newWsName={newWsName}
        setNewWsName={setNewWsName}
        newWsPath={newWsPath}
        setNewWsPath={setNewWsPath}
        newWsTargetHost={newWsTargetHost}
        newWsTargetOnline={newWsTargetOnline}
        getLocalProjectPathPlaceholder={getLocalProjectPathPlaceholder}
        handleBindProject={() => void handleBindProject()}
        remoteDirPickerOpen={remoteDirPickerOpen}
        setRemoteDirPickerOpen={setRemoteDirPickerOpen}
        newSessionTarget={newSessionTarget}
        setNewSessionTarget={setNewSessionTarget}
        newSessionWs={newSessionWs}
        newSessionWsId={newSessionWsId}
        newSessionMode={newSessionMode}
        setNewSessionMode={setNewSessionMode}
        newSessionWorktree={newSessionWorktree}
        setNewSessionWorktree={setNewSessionWorktree}
        worktreeConfigRevision={worktreeConfigRevision}
        creatingSession={creatingSession}
        sortedMarketEntries={sortedMarketEntries}
        assetCatalog={assetCatalog}
        selectedMarketKey={selectedMarketKey}
        setSelectedMarketKey={setSelectedMarketKey}
        marketOptionKey={marketOptionKey}
        newSessionYaml={newSessionYaml}
        newSessionInputs={newSessionInputs}
        setNewSessionInputs={setNewSessionInputs}
        newSessionInvalidKeys={newSessionInvalidKeys}
        setNewSessionInvalidKeys={setNewSessionInvalidKeys}
        customFlowId={customFlowId}
        setCustomFlowId={setCustomFlowId}
        newSessionOrchMode={newSessionOrchMode}
        setNewSessionOrchMode={setNewSessionOrchMode}
        extractLaunchHintText={extractLaunchHintText}
        handleCreatePlainChat={(hid, wsId, wt) => void handleCreatePlainChat(hid, wsId, wt)}
        handleCreateSession={() => void handleCreateSession()}
        deleteFlowTarget={deleteFlowTarget}
        closeDeleteFlowModal={closeDeleteFlowModal}
        deleteFlowRunning={deleteFlowRunning}
        deleteFlowUnfinished={deleteFlowUnfinished}
        deleteFlowNeedsAck={deleteFlowNeedsAck}
        deleteFlowAcknowledged={deleteFlowAcknowledged}
        setDeleteFlowAcknowledged={setDeleteFlowAcknowledged}
        deleteFlowActiveSummary={deleteFlowActiveSummary}
        handleConfirmDeleteSession={() => void handleConfirmDeleteSession()}
        deleteWsTarget={deleteWsTarget}
        closeDeleteWsModal={closeDeleteWsModal}
        deletingWorkspace={deletingWorkspace}
        deleteWsFlows={deleteWsFlows}
        deleteWsRunningCount={deleteWsRunningCount}
        deleteWsUnfinishedCount={deleteWsUnfinishedCount}
        deleteWsAcknowledged={deleteWsAcknowledged}
        setDeleteWsAcknowledged={setDeleteWsAcknowledged}
        handleConfirmDeleteWorkspace={() => void handleConfirmDeleteWorkspace()}
        configWsTarget={configWsTarget}
        configWsInitialTab={configWsInitialTab}
        setConfigWsTarget={setConfigWsTarget}
        openWorkspaceConfig={openWorkspaceConfig}
        onWorkspaceConfigSaved={(targetHost, updated) => {
          commitWorkspaceItems((prev) =>
            prev.map((item) =>
              item.hostId === targetHost && item.workspace.id === updated.id
                ? { ...item, workspace: updated }
                : item
            )
          );
          setWorktreeConfigRevision((prev) => prev + 1);
        }}
        removeWorktreeTarget={removeWorktreeTarget}
        setRemoveWorktreeTarget={setRemoveWorktreeTarget}
        onWorktreeRemoved={(wsId) => {
          void refreshProjectFlows(LOCAL_HOST_ID, wsId);
          void refreshFlowOverviews();
        }}
        remoteModalOpen={remoteModalOpen}
        setRemoteModalOpen={setRemoteModalOpen}
        onConnectedRemoteHost={(hostId) => {
          setCollapsedHosts((prev) => ({ ...prev, [hostId]: false }));
          void refreshWorkspacesForHost(hostId);
        }}
        settingsOpen={settingsOpen}
        setSettingsOpen={setSettingsOpen}
        settingsSection={settingsSection}
        openSettings={openSettings}
        runtimeConfigs={runtimeConfigs}
        setRuntimeConfigs={setRuntimeConfigs}
        plugins={plugins}
        setPlugins={setPlugins}
        sharedSkills={sharedSkills}
        setSharedSkills={setSharedSkills}
        sharedMcps={sharedMcps}
        setSharedMcps={setSharedMcps}
        onOpenAssetPackages={(sec) => {
          setMarketSection(sec);
          runWithStudioGuard(() => setTab("market"));
        }}
        aboutOpen={aboutOpen}
        setAboutOpen={setAboutOpen}
        cmdPaletteOpen={cmdPaletteOpen}
        setCmdPaletteOpen={setCmdPaletteOpen}
        flowOverviews={flowOverviews}
        localWorkspaces={localWorkspaces}
        pendingCount={pendingCount}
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
        onOpenFlowLocal={(wsId, flowId) =>
          runWithStudioGuard(() => {
            setActiveHostId(LOCAL_HOST_ID);
            setActiveWsId(wsId);
            setActiveFlowId(flowId);
            setTab("flow");
          })
        }
        openNewSessionModal={openNewSessionModal}
        openAddProjectModal={openAddProjectModal}
        handleToggleThemeFromContext={handleToggleThemeFromContext}
        onboardingOpen={onboardingOpen}
        onOpenOnboarding={() => setOnboardingOpen(true)}
        onCloseOnboarding={() => {
          setOnboardingOpen(false);
          try {
            window.localStorage.setItem(ONBOARDING_DISMISSED_KEY, "1");
          } catch {
            // ignore
          }
        }}
        onOnboardingWorkspaceCreated={async (ws) => {
          commitWorkspaceItems((prev) => [
            { hostId: LOCAL_HOST_ID, workspace: ws },
            ...prev.filter(
              (item) => !(item.hostId === LOCAL_HOST_ID && item.workspace.id === ws.id)
            ),
          ]);
          setActiveHostId(LOCAL_HOST_ID);
          setActiveWsId(ws.id);
          await refreshProjectFlows(LOCAL_HOST_ID, ws.id);
          await refreshFlowOverviews();
          setTab("tower");
        }}
      />
      </div>
      </div>
    </ContextMenuProvider>
  );
}
