import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  Bot,
  CheckSquare,
  Cpu,
  FolderGit2,
  FolderOpen,
  FolderPlus,
  LayoutDashboard,
  Moon,
  Palette,
  PanelLeftClose,
  PanelLeftOpen,
  Plug,
  Puzzle,
  Settings2,
  Store,
  Sun,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv, subscribeTauriEvent } from "./api";
import { WorkspaceConfigModal } from "./components/WorkspaceConfigModal";
import {
  Badge,
  BrandMark,
  Button,
  Field,
  Input,
  Modal,
  ThemePopover,
  ToastBanner,
} from "./components/ui";
import { THEME_PRESETS } from "./theme/themeConfig";
import { useTheme } from "./theme/ThemeProvider";
import type {
  AgentProfile,
  ApprovalRecord,
  FlowRecord,
  MarketEntry,
  PluginDescriptor,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WorkspaceRecord,
} from "./types";
import { AgentsView } from "./views/AgentsView";
import { ApprovalCenterView } from "./views/ApprovalCenterView";
import { FlowDetailView } from "./views/FlowDetailView";
import { KanbanBoardView } from "./views/KanbanBoardView";
import { MarketView } from "./views/MarketView";
import { McpView } from "./views/McpView";
import { PluginsView } from "./views/PluginsView";
import { RuntimesView } from "./views/RuntimesView";
import { SkillsView } from "./views/SkillsView";
import { WorkflowStudioView } from "./views/WorkflowStudioView";

type Tab =
  | "board"
  | "flow"
  | "approvals"
  | "studio"
  | "market"
  | "runtimes"
  | "agents"
  | "skills"
  | "mcps"
  | "plugins";

const NAV_LABELS: Record<Tab, string> = {
  board: "看板",
  flow: "工作流",
  approvals: "审批",
  studio: "编排器",
  market: "市场",
  runtimes: "运行时",
  agents: "Agents",
  skills: "Skills",
  mcps: "MCP",
  plugins: "插件",
};

export function App() {
  const { resolvedMode, theme, toggleMode } = useTheme();
  const [tab, setTab] = useState<Tab>("board");
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [themeOpen, setThemeOpen] = useState(false);

  const [workspaces, setWorkspaces] = useState<WorkspaceRecord[]>([]);
  const [activeWsId, setActiveWsId] = useState<string | null>(null);
  const [flows, setFlows] = useState<FlowRecord[]>([]);
  const [activeFlowId, setActiveFlowId] = useState<string | null>(null);
  const [approvals, setApprovals] = useState<ApprovalRecord[]>([]);
  const [marketEntries, setMarketEntries] = useState<MarketEntry[]>([]);
  const [runtimeConfigs, setRuntimeConfigs] = useState<RuntimeView[]>([]);
  const [plugins, setPlugins] = useState<PluginDescriptor[]>([]);
  const [agents, setAgents] = useState<AgentProfile[]>([]);
  const [sharedSkills, setSharedSkills] = useState<SharedSkill[]>([]);
  const [sharedMcps, setSharedMcps] = useState<SharedMcpServer[]>([]);
  const [wsModalOpen, setWsModalOpen] = useState(false);
  const [wsConfigOpen, setWsConfigOpen] = useState(false);
  const [newWsName, setNewWsName] = useState("");
  const [newWsPath, setNewWsPath] = useState("");
  const [banner, setBanner] = useState<{ tone: "info" | "warn"; text: string } | null>(null);

  const loadBootstrap = async () => {
    try {
      const [wsList, aprs, mkts, rtConfigs, plgs, ags, sks, mcps] = await Promise.all([
        api.listWorkspaces(),
        api.listApprovals(),
        api.marketSearch(""),
        api.listRuntimeConfigs(),
        api.listPlugins(),
        api.listAgents(),
        api.listSharedSkills(),
        api.listSharedMcps(),
      ]);
      setWorkspaces(wsList);
      setApprovals(aprs);
      setMarketEntries(mkts);
      setRuntimeConfigs(rtConfigs);
      setPlugins(plgs);
      setAgents(ags);
      setSharedSkills(sks);
      setSharedMcps(mcps);
      if (!activeWsId && wsList[0]) {
        setActiveWsId(wsList[0].id);
      }
      if (rtConfigs.length > 0 && rtConfigs.every((r) => !r.last_scanned_at)) {
        void api
          .scanLocalRuntimes()
          .then(setRuntimeConfigs)
          .catch(() => {});
      }
    } catch (e) {
      setBanner({ tone: "warn", text: String(e) });
    }
  };

  const refreshWorkspaceFlows = async (wsId: string) => {
    const [fl, aprs] = await Promise.all([api.listFlows(wsId), api.listApprovals()]);
    setFlows(fl);
    setApprovals(aprs);
  };

  useEffect(() => {
    void loadBootstrap();
    let active = true;
    const cleanups: Array<() => void> = [];
    void subscribeTauriEvent<{
      title: string;
      summary: string;
      flow_id: string;
    }>("zeroflow://notification", (msg) => {
      if (!active) return;
      setBanner({
        tone: "warn",
        text: `${msg.flow_id} · ${msg.title} — ${msg.summary}`,
      });
      void api.listApprovals().then((aprs) => {
        if (active) setApprovals(aprs);
      });
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<string>("zeroflow://approval-updated", () => {
      if (!active) return;
      void api.listApprovals().then((aprs) => {
        if (active) setApprovals(aprs);
      });
    }).then((fn) => cleanups.push(fn));

    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key === ",") {
        e.preventDefault();
        setThemeOpen((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKeyDown);

    return () => {
      active = false;
      window.removeEventListener("keydown", onKeyDown);
      for (const fn of cleanups) fn();
    };
  }, []);

  useEffect(() => {
    if (activeWsId) {
      void refreshWorkspaceFlows(activeWsId);
    }
  }, [activeWsId]);

  const handleBindWorkspace = async () => {
    if (!newWsName.trim() || !newWsPath.trim()) return;
    const ws = await api.registerWorkspace(newWsName.trim(), newWsPath.trim());
    setWorkspaces((prev) => [ws, ...prev.filter((w) => w.id !== ws.id)]);
    setActiveWsId(ws.id);
    setWsModalOpen(false);
    setNewWsName("");
    setNewWsPath("");
  };

  const handleStartFromMarket = async (
    marketId: string,
    version: string,
    inputs: Record<string, unknown>,
    flowId?: string
  ) => {
    if (!activeWsId) return;
    const yamlStr = await api.marketGetYaml(marketId, version);
    const created = await api.startFlow(activeWsId, yamlStr, inputs, flowId);
    await refreshWorkspaceFlows(activeWsId);
    setActiveFlowId(created.flow_id);
    setTab("flow");
  };

  const pendingCount = approvals.filter((a) => a.status === "pending").length;
  const readyRuntimesCount = runtimeConfigs.filter((r) => r.status === "ready").length;
  const enabledRuntimesCount = runtimeConfigs.filter((r) => r.enabled).length;
  const activeWs = workspaces.find((w) => w.id === activeWsId) ?? null;
  const currentPreset = THEME_PRESETS.find((p) => p.id === theme) ?? THEME_PRESETS[0];
  const swatchColor = currentPreset.preview[resolvedMode].accent;

  return (
    <div className={`zf-app-shell ${sidebarCollapsed ? "is-collapsed" : ""}`.trim()}>
      <aside className="zf-sidebar">
        <div className="zf-sidebar-brand">
          <div className="zf-brand-lockup" title="ZeroFlow">
            <BrandMark size={22} />
            {!sidebarCollapsed && <span className="zf-brand-name">ZeroFlow</span>}
          </div>
          {!sidebarCollapsed && (
            <Button
              variant="ghost"
              size="icon"
              title="收起侧边栏"
              aria-label="收起侧边栏"
              onClick={() => setSidebarCollapsed(true)}
            >
              <PanelLeftClose size={15} />
            </Button>
          )}
        </div>

        {sidebarCollapsed && (
          <div style={{ display: "flex", justifyContent: "center" }}>
            <Button
              variant="ghost"
              size="icon"
              title="展开侧边栏"
              aria-label="展开侧边栏"
              onClick={() => setSidebarCollapsed(false)}
            >
              <PanelLeftOpen size={15} />
            </Button>
          </div>
        )}

        <div className="zf-sidebar-scroll">
          <div className="zf-nav-group">
            {!sidebarCollapsed ? (
              <div className="zf-nav-group-header">
                <span>工作空间</span>
                <Button
                  variant="ghost"
                  size="xs"
                  title="绑定目录"
                  onClick={() => setWsModalOpen(true)}
                >
                  <FolderPlus size={12} /> 绑定
                </Button>
              </div>
            ) : (
              <div style={{ display: "flex", justifyContent: "center", marginBottom: 4 }}>
                <Button
                  variant="ghost"
                  size="icon"
                  title="绑定工作空间"
                  onClick={() => setWsModalOpen(true)}
                >
                  <FolderPlus size={14} />
                </Button>
              </div>
            )}

            {workspaces.length === 0 ? (
              !sidebarCollapsed && (
                <div
                  style={{
                    padding: "6px 8px",
                    fontSize: "var(--zf-text-xs)",
                    color: "var(--zf-text-faint)",
                  }}
                >
                  未绑定目录
                </div>
              )
            ) : (
              workspaces.map((ws) => {
                const isActive = activeWsId === ws.id;
                return (
                  <button
                    key={ws.id}
                    type="button"
                    title={`${ws.name}\n${ws.root_path}`}
                    className={`zf-nav-item ${isActive ? "is-active" : ""}`.trim()}
                    onClick={() => {
                      setActiveWsId(ws.id);
                      if (tab === "flow") setTab("board");
                    }}
                  >
                    <span className="zf-nav-item-main">
                      <FolderGit2 size={15} style={{ flexShrink: 0 }} />
                      {!sidebarCollapsed && <span className="zf-nav-label">{ws.name}</span>}
                    </span>
                  </button>
                );
              })
            )}
          </div>

          <div className="zf-nav-group">
            {!sidebarCollapsed && <div className="zf-nav-group-header">工作台</div>}

            <button
              type="button"
              title="看板"
              className={`zf-nav-item ${tab === "board" || tab === "flow" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("board")}
            >
              <span className="zf-nav-item-main">
                <LayoutDashboard size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">看板</span>}
              </span>
            </button>

            <button
              type="button"
              title="审批"
              className={`zf-nav-item ${tab === "approvals" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("approvals")}
            >
              <span className="zf-nav-item-main">
                <CheckSquare size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">审批</span>}
              </span>
              {!sidebarCollapsed && pendingCount > 0 && (
                <Badge variant="warn" className="zf-tabular">
                  {pendingCount}
                </Badge>
              )}
            </button>

            <button
              type="button"
              title="编排器"
              className={`zf-nav-item ${tab === "studio" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("studio")}
            >
              <span className="zf-nav-item-main">
                <Workflow size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">编排器</span>}
              </span>
            </button>

            <button
              type="button"
              title="市场"
              className={`zf-nav-item ${tab === "market" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("market")}
            >
              <span className="zf-nav-item-main">
                <Store size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">市场</span>}
              </span>
            </button>
          </div>

          <div className="zf-nav-group">
            {!sidebarCollapsed && <div className="zf-nav-group-header">配置</div>}

            <button
              type="button"
              title="运行时"
              className={`zf-nav-item ${tab === "runtimes" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("runtimes")}
            >
              <span className="zf-nav-item-main">
                <Cpu size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">运行时</span>}
              </span>
              {!sidebarCollapsed && runtimeConfigs.length > 0 && (
                <Badge variant="neutral" mono className="zf-tabular">
                  {readyRuntimesCount}/{enabledRuntimesCount}
                </Badge>
              )}
            </button>

            <button
              type="button"
              title="Agents"
              className={`zf-nav-item ${tab === "agents" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("agents")}
            >
              <span className="zf-nav-item-main">
                <Bot size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">Agents</span>}
              </span>
              {!sidebarCollapsed && agents.length > 0 && (
                <Badge variant="neutral" mono className="zf-tabular">
                  {agents.length}
                </Badge>
              )}
            </button>

            <button
              type="button"
              title="Skills"
              className={`zf-nav-item ${tab === "skills" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("skills")}
            >
              <span className="zf-nav-item-main">
                <BookOpen size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">Skills</span>}
              </span>
              {!sidebarCollapsed && sharedSkills.length > 0 && (
                <Badge variant="neutral" mono className="zf-tabular">
                  {sharedSkills.length}
                </Badge>
              )}
            </button>

            <button
              type="button"
              title="MCP"
              className={`zf-nav-item ${tab === "mcps" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("mcps")}
            >
              <span className="zf-nav-item-main">
                <Plug size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">MCP</span>}
              </span>
              {!sidebarCollapsed && sharedMcps.length > 0 && (
                <Badge variant="neutral" mono className="zf-tabular">
                  {sharedMcps.length}
                </Badge>
              )}
            </button>

            <button
              type="button"
              title="插件"
              className={`zf-nav-item ${tab === "plugins" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("plugins")}
            >
              <span className="zf-nav-item-main">
                <Puzzle size={15} style={{ flexShrink: 0 }} />
                {!sidebarCollapsed && <span className="zf-nav-label">插件</span>}
              </span>
              {!sidebarCollapsed && plugins.length > 0 && (
                <Badge variant="neutral" mono className="zf-tabular">
                  {plugins.length}
                </Badge>
              )}
            </button>
          </div>
        </div>

        <div className="zf-sidebar-footer">
          <button
            type="button"
            className="zf-theme-trigger"
            title="主题设置 (Ctrl + ,)"
            onClick={() => setThemeOpen(true)}
          >
            <span className="zf-theme-swatch-dot" style={{ background: swatchColor }} />
            {!sidebarCollapsed ? (
              <>
                <span className="zf-nav-label" style={{ flex: 1, textAlign: "left" }}>
                  {currentPreset.name}
                </span>
                <Palette size={13} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
              </>
            ) : null}
          </button>

          {!sidebarCollapsed && (
            <Button
              variant="outline"
              size="icon"
              title={resolvedMode === "dark" ? "亮色模式" : "暗色模式"}
              aria-label="切换亮暗模式"
              onClick={toggleMode}
            >
              {resolvedMode === "dark" ? <Sun size={14} /> : <Moon size={14} />}
            </Button>
          )}
        </div>
      </aside>

      <main className="zf-main-shell">
        <header className="zf-topbar">
          <div className="zf-topbar-left">
            <span style={{ fontSize: "var(--zf-text-sm)", fontWeight: 600, color: "var(--zf-text-primary)" }}>
              {NAV_LABELS[tab]}
            </span>
            {activeWs ? (
              <>
                <span style={{ color: "var(--zf-text-faint)" }}>/</span>
                <span className="zf-topbar-ws-name">{activeWs.name}</span>
                <span className="zf-topbar-ws-path" title={activeWs.root_path}>
                  {activeWs.root_path}
                </span>
                <Button
                  variant="ghost"
                  size="xs"
                  title="工作空间配置"
                  onClick={() => setWsConfigOpen(true)}
                >
                  <Settings2 size={13} /> 配置
                </Button>
              </>
            ) : (
              <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                未选择工作空间
              </span>
            )}
          </div>

          <div className="zf-topbar-right">
            <Button
              variant="ghost"
              size="icon"
              title="主题设置 (Ctrl + ,)"
              aria-label="主题设置"
              onClick={() => setThemeOpen(true)}
            >
              <Palette size={15} />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              title={resolvedMode === "dark" ? "亮色模式" : "暗色模式"}
              aria-label="切换亮暗模式"
              onClick={toggleMode}
            >
              {resolvedMode === "dark" ? <Sun size={15} /> : <Moon size={15} />}
            </Button>
          </div>
        </header>

        <div className="zf-content-viewport">
          {banner && (
            <ToastBanner tone={banner.tone} onClose={() => setBanner(null)}>
              {banner.text}
            </ToastBanner>
          )}

          {tab === "board" && (
            <KanbanBoardView
              workspaceId={activeWsId}
              flows={flows}
              marketEntries={marketEntries}
              onRefresh={() => {
                if (activeWsId) void refreshWorkspaceFlows(activeWsId);
              }}
              onSelectFlow={(fid) => {
                setActiveFlowId(fid);
                setTab("flow");
              }}
              onStartFromMarket={handleStartFromMarket}
            />
          )}

          {tab === "flow" && activeWsId && activeFlowId && (
            <FlowDetailView
              workspaceId={activeWsId}
              flowId={activeFlowId}
              runtimeConfigs={runtimeConfigs}
              activeWorkspace={activeWs}
              onBack={() => {
                setTab("board");
                void refreshWorkspaceFlows(activeWsId);
              }}
              onOpenApprovals={() => setTab("approvals")}
            />
          )}

          {tab === "approvals" && (
            <ApprovalCenterView
              workspaceId={activeWsId}
              approvals={approvals}
              onRefresh={async () => {
                const list = await api.listApprovals();
                setApprovals(list);
                if (activeWsId) await refreshWorkspaceFlows(activeWsId);
              }}
            />
          )}

          {tab === "studio" && (
            <WorkflowStudioView
              marketEntries={marketEntries}
              runtimeConfigs={runtimeConfigs}
              agents={agents}
              sharedSkills={sharedSkills}
              sharedMcps={sharedMcps}
              onPublished={async () => {
                const mkts = await api.marketSearch("");
                setMarketEntries(mkts);
              }}
            />
          )}

          {tab === "market" && (
            <MarketView
              entries={marketEntries}
              hasWorkspace={activeWsId !== null}
              onSearch={async (q) => {
                const mkts = await api.marketSearch(q);
                setMarketEntries(mkts);
              }}
              onInstantiate={(mid, ver) => handleStartFromMarket(mid, ver, {})}
              onDeleted={async () => {
                const mkts = await api.marketSearch("");
                setMarketEntries(mkts);
              }}
            />
          )}

          {tab === "runtimes" && (
            <RuntimesView runtimeConfigs={runtimeConfigs} onUpdated={setRuntimeConfigs} />
          )}

          {tab === "agents" && (
            <AgentsView
              agents={agents}
              runtimeConfigs={runtimeConfigs}
              sharedSkills={sharedSkills}
              sharedMcps={sharedMcps}
              onUpdated={setAgents}
            />
          )}

          {tab === "skills" && (
            <SkillsView skills={sharedSkills} onUpdated={setSharedSkills} />
          )}

          {tab === "mcps" && (
            <McpView mcps={sharedMcps} onUpdated={setSharedMcps} />
          )}

          {tab === "plugins" && <PluginsView plugins={plugins} onUpdated={setPlugins} />}
        </div>
      </main>

      <Modal
        open={wsModalOpen}
        onClose={() => setWsModalOpen(false)}
        title="绑定工作空间"
        footer={
          <>
            <Button variant="ghost" onClick={() => setWsModalOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={!newWsName.trim() || !newWsPath.trim()}
              onClick={() => void handleBindWorkspace()}
            >
              绑定
            </Button>
          </>
        }
      >
        <Field label="名称">
          <Input
            placeholder="ZeroFlow"
            value={newWsName}
            onChange={(e) => setNewWsName(e.target.value)}
          />
        </Field>
        <Field label="本地路径">
          <div style={{ display: "flex", gap: 8 }}>
            <Input
              placeholder="E:\\projects\\demo"
              value={newWsPath}
              onChange={(e) => setNewWsPath(e.target.value)}
            />
            <Button
              variant="secondary"
              onClick={async () => {
                if (!isTauriEnv()) return;
                const picked = await open({ directory: true, multiple: false });
                if (typeof picked === "string") setNewWsPath(picked);
              }}
            >
              <FolderOpen size={14} /> 浏览
            </Button>
          </div>
        </Field>
      </Modal>

      <WorkspaceConfigModal
        open={wsConfigOpen}
        workspace={activeWs}
        runtimeConfigs={runtimeConfigs}
        sharedSkills={sharedSkills}
        sharedMcps={sharedMcps}
        onClose={() => setWsConfigOpen(false)}
        onSaved={(updated) => {
          setWorkspaces((prev) => prev.map((w) => (w.id === updated.id ? updated : w)));
          setBanner({ tone: "info", text: `已保存 ${updated.name}` });
        }}
      />

      <ThemePopover open={themeOpen} onClose={() => setThemeOpen(false)} />
    </div>
  );
}
