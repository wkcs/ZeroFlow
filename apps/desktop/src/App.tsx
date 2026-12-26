import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Activity,
  Archive,
  ArchiveRestore,
  CheckSquare,
  Command,
  Folder,
  FolderOpen,
  FolderPlus,
  HeartPulse,
  MessageSquarePlus,
  Play,
  Plug,
  Plus,
  Search,
  Server,
  Settings,
  Settings2,
  SlidersHorizontal,
  Store,
  Terminal,
  Trash2,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv, subscribeTauriEvent } from "./api";
import { CommandPalette } from "./components/CommandPalette";
import { OnboardingWizardModal } from "./components/OnboardingWizardModal";
import { WindowTitleBar } from "./components/WindowTitleBar";
import { WorkspaceConfigModal } from "./components/WorkspaceConfigModal";
import {
  FlowLaunchForm,
  buildDefaultInputValues,
  extractWorkflowInputs,
  serializeLaunchInputs,
} from "./components/flow/FlowLaunchForm";
import { RemoteConnectModal } from "./components/remote/RemoteConnectModal";
import { RemoteConnectionOverlay } from "./components/remote/RemoteConnectionOverlay";
import { RemotePathPickerModal } from "./components/remote/RemotePathPickerModal";
import {
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Modal,
  Select,
  ToastHost,
  toast,
} from "./components/ui";
import type {
  AgentProfile,
  ApprovalRecord,
  AssetMarketCatalog,
  FlowOverview,
  FlowRecord,
  MarketEntry,
  PluginDescriptor,
  RemoteConnectionStatus,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WindowContext,
  WorkspaceRecord,
} from "./types";
import { ApprovalCenterView } from "./views/ApprovalCenterView";
import { ControlTowerView } from "./views/ControlTowerView";
import { FlowDetailView } from "./views/FlowDetailView";
import { MarketView } from "./views/MarketView";
import { OpsConsoleView } from "./views/OpsConsoleView";
import { SettingsView } from "./views/SettingsView";
import {
  WorkflowStudioView,
  type WorkflowStudioHandle,
} from "./views/WorkflowStudioView";

type Tab = "tower" | "flow" | "approvals" | "ops" | "studio" | "market" | "settings";
const ONBOARDING_DISMISSED_KEY = "zeroflow.onboarding.dismissed.v4";

const DEFAULT_VISIBLE_SESSIONS = 6;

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

function getSessionDisplayTitle(flow: FlowRecord): string {
  try {
    const parsed = JSON.parse(flow.inputs_json) as Record<string, unknown>;
    for (const key of ["user_request", "requirement", "bug_report"]) {
      const val = parsed?.[key];
      if (typeof val === "string") {
        const firstLine = val
          .split(/\r?\n/)
          .map((l) => l.trim())
          .find((l) => l.length > 0);
        if (firstLine) return firstLine;
      }
    }
  } catch {
    // fallback to workflow_name
  }
  return flow.workflow_name || flow.flow_id;
}

function formatRelativeTime(iso: string): string {
  const ts = Date.parse(iso);
  if (Number.isNaN(ts)) return "";
  const diffSec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (diffSec < 60) return "刚刚";
  const mins = Math.floor(diffSec / 60);
  if (mins < 60) return `${mins}m`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months}mo`;
  return `${Math.floor(days / 365)}y`;
}

function sortFlowsByUpdatedDesc(list: FlowRecord[]): FlowRecord[] {
  return [...list].sort((a, b) => {
    const ta = Date.parse(a.updated_at || a.created_at) || 0;
    const tb = Date.parse(b.updated_at || b.created_at) || 0;
    if (tb !== ta) return tb - ta;
    return b.flow_id.localeCompare(a.flow_id);
  });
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

export function App() {
  const [windowContext, setWindowContext] = useState<WindowContext | null>(null);
  const [remoteModalOpen, setRemoteModalOpen] = useState(false);
  const [remoteDirPickerOpen, setRemoteDirPickerOpen] = useState(false);

  const [tab, setTab] = useState<Tab>("tower");
  const [studioDirty, setStudioDirty] = useState(false);
  const [studioTargetEntryKey, setStudioTargetEntryKey] = useState<string | null>(null);
  const [studioDraftYaml, setStudioDraftYaml] = useState<string | null>(null);
  const [focusNodeKey, setFocusNodeKey] = useState<string | null>(null);
  const [cmdPaletteOpen, setCmdPaletteOpen] = useState(false);
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [windowMaximized, setWindowMaximized] = useState(false);

  const studioRef = useRef<WorkflowStudioHandle | null>(null);
  const tabRef = useRef<Tab>(tab);
  const studioDirtyRef = useRef(false);
  const bypassCloseGuardRef = useRef(false);
  const wasBackendReadyRef = useRef(false);
  tabRef.current = tab;
  studioDirtyRef.current = studioDirty;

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
    plugins: [],
  });
  const [runtimeConfigs, setRuntimeConfigs] = useState<RuntimeView[]>([]);
  const [plugins, setPlugins] = useState<PluginDescriptor[]>([]);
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
  const [newWsName, setNewWsName] = useState("");
  const [newWsPath, setNewWsPath] = useState("");

  // New Session Modal (v4.0 动态解析 inputs Schema)
  const [newSessionWsId, setNewSessionWsId] = useState<string | null>(null);
  const [selectedMarketKey, setSelectedMarketKey] = useState("");
  const [newSessionYaml, setNewSessionYaml] = useState<string | null>(null);
  const [newSessionInputs, setNewSessionInputs] = useState<Record<string, unknown>>({});
  const [customFlowId, setCustomFlowId] = useState("");
  const [creatingSession, setCreatingSession] = useState(false);

  // Delete Session Confirmation Modal
  const [deleteFlowTarget, setDeleteFlowTarget] = useState<{
    workspaceId: string;
    flow: FlowRecord;
  } | null>(null);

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
    void api
      .marketGetYaml(mid, ver)
      .then((raw) => {
        if (!active) return;
        setNewSessionYaml(raw);
        setNewSessionInputs(buildDefaultInputValues(extractWorkflowInputs(raw)));
      })
      .catch(() => {
        if (active) setNewSessionYaml(null);
      });
    return () => {
      active = false;
    };
  }, [newSessionWsId, selectedMarketKey]);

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
          return [ws.id, [] as FlowRecord[]] as const;
        }
      })
    );
    const map: Record<string, FlowRecord[]> = {};
    for (const [wsId, list] of entries) {
      map[wsId] = list;
    }
    setFlowsByWorkspace(map);
    return map;
  }, []);

  const refreshProjectFlows = useCallback(async (wsId: string) => {
    const [fl, aprs] = await Promise.all([api.listFlows(wsId), api.listApprovals()]);
    const sorted = sortFlowsByUpdatedDesc(fl);
    setFlowsByWorkspace((prev) => ({ ...prev, [wsId]: sorted }));
    setApprovals(aprs);
    return sorted;
  }, []);

  const refreshAllAssetsAndPlugins = useCallback(async () => {
    try {
      const [cat, mkts, plgs, ags, sks, mcps] = await Promise.all([
        api.assetMarketCatalog(""),
        api.marketSearch(""),
        api.listPlugins(),
        api.listAgents(),
        api.listSharedSkills(),
        api.listSharedMcps(),
      ]);
      setAssetCatalog(cat);
      setMarketEntries(mkts);
      setPlugins(plgs);
      setAgents(ags);
      setSharedSkills(sks);
      setSharedMcps(mcps);
    } catch (e) {
      toast.err(String(e));
    }
  }, []);

  const loadBootstrap = useCallback(async () => {
    try {
      const [wsList, aprs, cat, mkts, rtConfigs, plgs, ags, sks, mcps] = await Promise.all([
        api.listWorkspaces(),
        api.listApprovals(),
        api.assetMarketCatalog(""),
        api.marketSearch(""),
        api.listRuntimeConfigs(),
        api.listPlugins(),
        api.listAgents(),
        api.listSharedSkills(),
        api.listSharedMcps(),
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

    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setCmdPaletteOpen((prev) => !prev);
      } else if ((e.ctrlKey || e.metaKey) && e.key === ",") {
        e.preventDefault();
        runWithStudioGuard(() => {
          setTab((prev) => (prev === "settings" ? "tower" : "settings"));
        });
      } else if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "r") {
        e.preventDefault();
        setRemoteModalOpen((prev) => !prev);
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
  }, [runWithStudioGuard]);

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

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [isBackendReady, loadBootstrap, refreshAllProjectFlows, refreshFlowOverviews]);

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
    flowId?: string
  ) => {
    const created = await api.startFlow(targetWsId, yamlStr, inputs, flowId);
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
    flowId?: string
  ) => {
    const yamlStr = await api.marketGetYaml(marketId, version);
    await handleStartFromYaml(targetWsId, yamlStr, inputs, flowId);
  };

  const openNewSessionModal = (wsId: string) => {
    runWithStudioGuard(() => {
      if (
        sortedMarketEntries.length > 0 &&
        !sortedMarketEntries.some((m) => marketOptionKey(m) === selectedMarketKey)
      ) {
        setSelectedMarketKey(marketOptionKey(sortedMarketEntries[0]));
      }
      setNewSessionWsId(wsId);
    });
  };

  const handleCreateSession = async () => {
    if (!newSessionWsId) return;
    const chosenEntry =
      sortedMarketEntries.find((m) => marketOptionKey(m) === selectedMarketKey) ??
      sortedMarketEntries[0];
    if (!chosenEntry) return;
    setCreatingSession(true);
    try {
      const fields = extractWorkflowInputs(newSessionYaml);
      const inputs = serializeLaunchInputs(fields, newSessionInputs);
      await handleStartFromMarket(
        newSessionWsId,
        chosenEntry.id,
        chosenEntry.version,
        inputs,
        customFlowId.trim() || undefined
      );
      setNewSessionWsId(null);
      setNewSessionInputs({});
      setCustomFlowId("");
      toast.ok("已启动工程工作流");
    } catch (e) {
      toast.err(String(e));
    } finally {
      setCreatingSession(false);
    }
  };

  const handleToggleArchiveSession = async (wsId: string, flow: FlowRecord) => {
    try {
      if (flow.status === "archived") {
        await api.unarchiveFlow(wsId, flow.flow_id);
        toast.ok("已取消归档");
      } else {
        await api.archiveFlow(wsId, flow.flow_id);
        toast.ok("已归档会话");
      }
      await refreshProjectFlows(wsId);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleConfirmDeleteSession = async () => {
    if (!deleteFlowTarget) return;
    const { workspaceId, flow } = deleteFlowTarget;
    try {
      await api.deleteFlow(workspaceId, flow.flow_id);
      const updated = await refreshProjectFlows(workspaceId);
      if (activeFlowId === flow.flow_id) {
        const nextFlow = updated.find((f) => f.status !== "archived") ?? updated[0] ?? null;
        setActiveFlowId(nextFlow?.flow_id ?? null);
      }
      setDeleteFlowTarget(null);
      toast.ok("已删除会话");
    } catch (e) {
      toast.err(String(e));
      setDeleteFlowTarget(null);
    }
  };

  const pendingCount = approvals.filter((a) => a.status === "pending").length;
  const activeWs = workspaces.find((w) => w.id === activeWsId) ?? null;
  const newSessionWs = workspaces.find((w) => w.id === newSessionWsId) ?? null;
  const activeFlow =
    activeWsId && activeFlowId
      ? (flowsByWorkspace[activeWsId] ?? []).find((f) => f.flow_id === activeFlowId) ?? null
      : null;

  const titlebarContext = (() => {
    switch (tab) {
      case "tower":
        return { sub: null, title: "运行态势总览" };
      case "flow":
        return {
          sub: activeWs?.name ?? null,
          title: activeFlow ? getSessionDisplayTitle(activeFlow) : null,
        };
      case "approvals":
        return { sub: null, title: "决策收件箱" };
      case "ops":
        return { sub: null, title: "长时运维与工程度量" };
      case "studio":
        return {
          sub: null,
          title: studioDirty ? "编排工坊 · 有未发布修改" : "编排工坊",
        };
      case "market":
        return { sub: null, title: "资产集市" };
      case "settings":
        return { sub: null, title: "设置" };
    }
  })();

  const filterNeedle = sessionFilter.trim().toLowerCase();

  return (
    <div
      className={`zf-window-frame ${isTauriEnv() ? "is-tauri" : ""} ${
        windowMaximized ? "is-maximized" : ""
      } ${remoteKind === "ssh" ? "is-remote-ssh" : ""} ${
        remoteKind === "wsl" ? "is-remote-wsl" : ""
      }`.trim()}
    >
      <WindowTitleBar
        sidebarCollapsed={sidebarCollapsed}
        onToggleSidebar={() => setSidebarCollapsed((prev) => !prev)}
        contextSub={titlebarContext.sub}
        contextTitle={titlebarContext.title}
        onMaximizedChange={setWindowMaximized}
        windowContext={windowContext}
        onOpenRemoteModal={() => setRemoteModalOpen(true)}
      />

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
      <div className={`zf-app-shell ${sidebarCollapsed ? "is-collapsed" : ""}`.trim()}>
        <aside className="zf-sidebar">
          <div className="zf-sidebar-scroll">
          {/* 工作台核心顶层导航 + Cmd+K 命令面板入口 */}
          <div className="zf-nav-group">
            {!sidebarCollapsed && (
              <button
                type="button"
                className="zf-sidebar-cmdk-btn"
                title="打开全局命令面板 (Ctrl+K)"
                onClick={() => setCmdPaletteOpen(true)}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                  <Command size={12} />
                  <span>搜索命令</span>
                </span>
                <kbd className="zf-kbd">Ctrl+K</kbd>
              </button>
            )}

            <button
              type="button"
              title="运行态势总览"
              className={`zf-nav-item ${tab === "tower" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("tower"))}
            >
              <span className="zf-nav-item-main">
                <Activity size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">运行态势</span>}
              </span>
            </button>

            <button
              type="button"
              title="决策收件箱（跨项目）"
              className={`zf-nav-item ${tab === "approvals" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("approvals"))}
            >
              <span className="zf-nav-item-main">
                <CheckSquare size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">决策收件箱</span>}
              </span>
              {!sidebarCollapsed && pendingCount > 0 && (
                <span className="zf-settings-tab-count zf-tabular" style={{ color: "var(--zf-warn-fg)", fontWeight: 500 }}>
                  {pendingCount}
                </span>
              )}
            </button>

            <button
              type="button"
              title="长时运维与度量（Watchdog / Worktree / 成本 / 外部告警）"
              className={`zf-nav-item ${tab === "ops" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("ops"))}
            >
              <span className="zf-nav-item-main">
                <HeartPulse size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">运维与度量</span>}
              </span>
            </button>

            <button
              type="button"
              title={studioDirty ? "编排工坊（有未发布修改）" : "编排工坊"}
              className={`zf-nav-item ${tab === "studio" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("studio")}
            >
              <span className="zf-nav-item-main">
                <Workflow size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">编排工坊</span>}
              </span>
              {studioDirty && (
                <span
                  className="zf-studio-nav-dirty-dot"
                  title="有未发布修改"
                  aria-label="编排工坊有未发布修改"
                />
              )}
            </button>

            <button
              type="button"
              title="资产集市"
              className={`zf-nav-item ${tab === "market" ? "is-active" : ""}`.trim()}
              onClick={() => runWithStudioGuard(() => setTab("market"))}
            >
              <span className="zf-nav-item-main">
                <Store size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">资产集市</span>}
              </span>
            </button>
          </div>

          {/* 项目与所属会话列表 */}
          <div className="zf-nav-group zf-projects-group">
            {!sidebarCollapsed ? (
              <div className="zf-nav-group-header zf-projects-header">
                <span>项目</span>
                <div className="zf-projects-header-actions">
                  <button
                    type="button"
                    className={`zf-sidebar-icon-btn ${filterPanelOpen || showArchived || sessionFilter ? "is-active" : ""}`.trim()}
                    title="筛选会话 / 显示已归档"
                    aria-label="筛选会话"
                    onClick={() => setFilterPanelOpen((prev) => !prev)}
                  >
                    <SlidersHorizontal size={13} />
                  </button>
                  <button
                    type="button"
                    className="zf-sidebar-icon-btn"
                    title="添加项目"
                    aria-label="添加项目"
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
                  title="添加项目"
                  onClick={() => setWsModalOpen(true)}
                >
                  <FolderPlus size={14} />
                </Button>
              </div>
            )}

            {!sidebarCollapsed && filterPanelOpen && (
              <div className="zf-projects-filter-bar">
                <Input
                  leftIcon={<Search size={12} />}
                  placeholder="搜索会话..."
                  value={sessionFilter}
                  onChange={(e) => setSessionFilter(e.target.value)}
                />
                <label className="zf-projects-archive-toggle">
                  <input
                    type="checkbox"
                    checked={showArchived}
                    onChange={(e) => setShowArchived(e.target.checked)}
                  />
                  <span>显示已归档会话</span>
                </label>
              </div>
            )}

            {workspaces.length === 0 ? (
              !sidebarCollapsed && (
                <div className="zf-projects-empty">
                  <span>暂无项目</span>
                  <Button variant="ghost" size="xs" onClick={() => setWsModalOpen(true)}>
                    <FolderPlus size={12} /> 添加项目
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
                      f.flow_id.toLowerCase().includes(filterNeedle)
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
                      >
                        <button
                          type="button"
                          className="zf-project-row-main"
                          title={`${ws.name}\n${ws.root_path}`}
                          onClick={() => {
                            setActiveWsId(ws.id);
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
                              setConfigWsTarget(ws);
                            }}
                          >
                            <Settings2 size={12} />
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
                              {filterNeedle ? "无匹配会话" : "新建会话"}
                            </button>
                          ) : (
                            <>
                              {shownFlows.map((flow) => {
                                const isSelected =
                                  tab === "flow" && activeFlowId === flow.flow_id;
                                const title = getSessionDisplayTitle(flow);
                                const dotCls = statusDotClass(flow.status);
                                const relTime = formatRelativeTime(
                                  flow.updated_at || flow.created_at
                                );
                                const isArchived = flow.status === "archived";

                                return (
                                  <div
                                    key={flow.flow_id}
                                    className={`zf-session-row ${isSelected ? "is-active" : ""} ${isArchived ? "is-archived" : ""}`.trim()}
                                  >
                                    <button
                                      type="button"
                                      className="zf-session-row-main"
                                      title={`${title}\n${flow.workflow_name} (${flow.flow_id}) · ${flow.status}`}
                                      onClick={() => {
                                        runWithStudioGuard(() => {
                                          setActiveWsId(ws.id);
                                          setActiveFlowId(flow.flow_id);
                                          setTab("flow");
                                        });
                                      }}
                                    >
                                      {dotCls && (
                                        <span
                                          className={`zf-session-dot ${dotCls}`}
                                          aria-hidden="true"
                                        />
                                      )}
                                      <span className="zf-session-title">{title}</span>
                                    </button>

                                    <span className="zf-session-time zf-tabular">{relTime}</span>

                                    <div className="zf-session-row-actions">
                                      <button
                                        type="button"
                                        className="zf-sidebar-icon-btn"
                                        title={isArchived ? "取消归档" : "归档会话"}
                                        aria-label={isArchived ? "取消归档" : "归档会话"}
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
                                        title="删除会话"
                                        aria-label="删除会话"
                                        onClick={(e) => {
                                          e.stopPropagation();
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
                                  展开其余 {remainingCount} 个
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
                                    收起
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

        {/* 左下角：VS Code 风格远程连接入口 + 设置 */}
        <div className="zf-sidebar-footer">
          <button
            type="button"
            title={
              isRemote && remoteLabel
                ? `当前远端：${remoteKind === "wsl" ? "WSL" : "SSH"} · ${remoteLabel}（点击切换或打开其他远端窗口）`
                : "远程连接 · SSH / WSL (Ctrl + Shift + R)"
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
                <Terminal size={15} style={{ flexShrink: 0 }} />
              ) : remoteKind === "ssh" ? (
                <Server size={15} style={{ flexShrink: 0 }} />
              ) : (
                <Plug size={15} style={{ flexShrink: 0 }} />
              )}
              {!sidebarCollapsed && (
                <span className="zf-nav-label">
                  {isRemote && remoteLabel
                    ? `${remoteKind === "wsl" ? "WSL" : "SSH"}: ${remoteLabel}`
                    : "远程 · SSH / WSL"}
                </span>
              )}
            </span>
          </button>

          <button
            type="button"
            title="设置 (Ctrl + ,)"
            className={`zf-nav-item zf-sidebar-settings-btn ${tab === "settings" ? "is-active" : ""}`.trim()}
            onClick={() => runWithStudioGuard(() => setTab("settings"))}
          >
            <span className="zf-nav-item-main">
              <Settings size={15} style={{ flexShrink: 0 }} />
              {!sidebarCollapsed && <span className="zf-nav-label">设置</span>}
            </span>
          </button>
        </div>
      </aside>

      <main className="zf-main-shell">
        <div className="zf-content-viewport">
          {tab === "tower" && (
            <ControlTowerView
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
              onOpenApprovals={() => setTab("approvals")}
              onOpenStudio={() => setTab("studio")}
              onAddWorkspace={() => setWsModalOpen(true)}
              onStartFlow={handleStartFromMarket}
            />
          )}

          {activeWsId && activeFlowId && (
            <div
              style={{
                display: tab === "flow" ? "flex" : "none",
                flexDirection: "column",
                flex: 1,
                minHeight: 0,
              }}
            >
              <FlowDetailView
                workspaceId={activeWsId}
                flowId={activeFlowId}
                runtimeConfigs={runtimeConfigs}
                agents={agents}
                sharedMcps={sharedMcps}
                activeWorkspace={activeWs}
                focusNodeKey={focusNodeKey}
                onFocusNodeConsumed={() => setFocusNodeKey(null)}
                isVisible={tab === "flow"}
                onOpenApprovals={() => setTab("approvals")}
                onOpenSettings={() => runWithStudioGuard(() => setTab("settings"))}
                onAgentsUpdated={setAgents}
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

          {tab === "flow" && !(activeWsId && activeFlowId) && (
            workspaces.length === 0 ? (
              <Card style={{ maxWidth: 440, margin: "64px auto" }} padding="lg">
                <EmptyState
                  icon={<FolderPlus size={20} />}
                  title={isRemote ? `添加远端项目 (${remoteLabel ?? "Remote"})` : "添加本地项目"}
                  description={
                    isRemote
                      ? "将远端主机上的代码仓库目录添加为 ZeroFlow 项目，所有运行时、金库与 Git Worktree 均仅在远端执行。"
                      : "将代码仓库目录添加为 ZeroFlow 项目后，即可在左侧项目下直接发起并管理多智能体工作流会话。"
                  }
                  action={
                    <Button variant="primary" size="sm" onClick={() => setWsModalOpen(true)}>
                      <FolderPlus size={14} /> 添加项目
                    </Button>
                  }
                />
              </Card>
            ) : (
              <Card style={{ maxWidth: 440, margin: "64px auto" }} padding="lg">
                <EmptyState
                  icon={<MessageSquarePlus size={20} />}
                  title={activeWs ? `在「${activeWs.name}」中开始新会话` : "选择或新建会话"}
                  description="从左侧项目下方选择已有会话，或点击下方按钮选择工作流模板新建会话。"
                  action={
                    activeWs ? (
                      <Button
                        variant="primary"
                        size="sm"
                        onClick={() => openNewSessionModal(activeWs.id)}
                      >
                        <Plus size={14} /> 新建会话
                      </Button>
                    ) : undefined
                  }
                />
              </Card>
            )
          )}

          {tab === "approvals" && (
            <ApprovalCenterView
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
            />
          )}

          {tab === "ops" && (
            <OpsConsoleView
              workspaces={workspaces}
              activeWorkspaceId={activeWsId}
              flowOverviews={flowOverviews}
              onJumpToFlowNode={(wsId, flowId, nodeKey) => {
                setActiveWsId(wsId);
                setActiveFlowId(flowId);
                setFocusNodeKey(nodeKey ?? null);
                setTab("flow");
              }}
            />
          )}

          {tab === "studio" && (
            <WorkflowStudioView
              ref={studioRef}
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
              onDirtyChange={setStudioDirty}
              onAgentsUpdated={setAgents}
              onRunWorkflowYaml={handleStartFromYaml}
              onPublished={refreshAllAssetsAndPlugins}
            />
          )}

          {tab === "market" && (
            <MarketView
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
            />
          )}

          {tab === "settings" && (
            <SettingsView
              runtimeConfigs={runtimeConfigs}
              onRuntimeConfigsUpdated={setRuntimeConfigs}
              agents={agents}
              onAgentsUpdated={setAgents}
              sharedSkills={sharedSkills}
              onSharedSkillsUpdated={setSharedSkills}
              sharedMcps={sharedMcps}
              onSharedMcpsUpdated={setSharedMcps}
              plugins={plugins}
              onPluginsUpdated={setPlugins}
              onAssetsChanged={refreshAllAssetsAndPlugins}
              isRemote={isRemote}
              remoteLabel={remoteLabel}
              onOpenOnboarding={() => setOnboardingOpen(true)}
            />
          )}
        </div>
      </main>

      {/* 添加项目 Modal */}
      <Modal
        open={wsModalOpen}
        onClose={() => setWsModalOpen(false)}
        title="添加项目"
        footer={
          <>
            <Button variant="ghost" onClick={() => setWsModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={!newWsName.trim() || !newWsPath.trim()}
              onClick={() => void handleBindProject()}
            >
              添加
            </Button>
          </>
        }
      >
        <Field label="项目名称">
          <Input
            placeholder="ZeroFlow"
            value={newWsName}
            onChange={(e) => setNewWsName(e.target.value)}
          />
        </Field>
        <Field label={isRemote ? `远端路径 (${remoteLabel ?? "Remote"})` : "本地路径"}>
          <div style={{ display: "flex", gap: 8 }}>
            <Input
              className="zf-mono"
              placeholder={isRemote ? "/home/user/projects/demo" : "E:\\projects\\demo"}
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

      {/* 新建会话 Modal */}
      <Modal
        open={newSessionWsId !== null}
        onClose={() => setNewSessionWsId(null)}
        title={newSessionWs ? `新建会话 · ${newSessionWs.name}` : "新建会话"}
        footer={
          <>
            <Button variant="ghost" onClick={() => setNewSessionWsId(null)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={creatingSession || sortedMarketEntries.length === 0}
              onClick={() => void handleCreateSession()}
            >
              <Play size={13} /> {creatingSession ? "创建中..." : "创建并进入"}
            </Button>
          </>
        }
      >
        <Field label="工作流资产">
          <Select
            value={selectedMarketKey}
            onChange={(e) => setSelectedMarketKey(e.target.value)}
          >
            {sortedMarketEntries.map((m) => {
              const matchedWf = assetCatalog.workflows.find(
                (w) => w.entry_key === marketOptionKey(m) || (w.plugin_id === m.id && w.version === m.version)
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
          onChangeValues={setNewSessionInputs}
          customFlowId={customFlowId}
          onChangeCustomFlowId={setCustomFlowId}
        />
      </Modal>

      {/* 删除会话确认 Modal */}
      <Modal
        open={deleteFlowTarget !== null}
        onClose={() => setDeleteFlowTarget(null)}
        title="删除会话"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteFlowTarget(null)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void handleConfirmDeleteSession()}>
              确认删除
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定要永久删除会话{" "}
          <strong>
            {deleteFlowTarget ? getSessionDisplayTitle(deleteFlowTarget.flow) : ""}
          </strong>{" "}
          （<code className="zf-inline-code">{deleteFlowTarget?.flow.flow_id}</code>）及其关联的{" "}
          <code className="zf-inline-code">.zeroflow</code> 交付产物记录？此操作不可撤销。
        </div>
      </Modal>

      {/* 项目配置 Modal */}
      <WorkspaceConfigModal
        open={configWsTarget !== null}
        workspace={configWsTarget}
        runtimeConfigs={runtimeConfigs}
        sharedSkills={sharedSkills}
        sharedMcps={sharedMcps}
        onClose={() => setConfigWsTarget(null)}
        onSaved={(updated) => {
          setWorkspaces((prev) => prev.map((w) => (w.id === updated.id ? updated : w)));
          toast.ok(`已保存项目「${updated.name}」配置`);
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

      {/* 全局命令面板 (Ctrl+K / Cmd+K) */}
      <CommandPalette
        open={cmdPaletteOpen}
        onClose={() => setCmdPaletteOpen(false)}
        overviews={flowOverviews}
        workspaces={workspaces}
        pendingApprovals={pendingCount}
        onNavigateTab={(nextTab) => runWithStudioGuard(() => setTab(nextTab))}
        onOpenFlow={(wsId, flowId) =>
          runWithStudioGuard(() => {
            setActiveWsId(wsId);
            setActiveFlowId(flowId);
            setTab("flow");
          })
        }
        onNewSession={(wsId) => openNewSessionModal(wsId)}
        onAddWorkspace={() => setWsModalOpen(true)}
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
  );
}
