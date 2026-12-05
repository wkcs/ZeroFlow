import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  CheckSquare,
  Cpu,
  FolderPlus,
  LayoutDashboard,
  Store,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv, subscribeTauriEvent } from "./api";
import type {
  ApprovalRecord,
  FlowRecord,
  MarketEntry,
  RuntimeInfo,
  WorkspaceRecord,
} from "./types";
import { ApprovalCenterView } from "./views/ApprovalCenterView";
import { FlowDetailView } from "./views/FlowDetailView";
import { KanbanBoardView } from "./views/KanbanBoardView";
import { MarketView } from "./views/MarketView";
import { RuntimesPluginsView } from "./views/RuntimesPluginsView";
import { WorkflowStudioView } from "./views/WorkflowStudioView";

type Tab = "board" | "flow" | "approvals" | "studio" | "market" | "runtimes";

export function App() {
  const [tab, setTab] = useState<Tab>("board");
  const [workspaces, setWorkspaces] = useState<WorkspaceRecord[]>([]);
  const [activeWsId, setActiveWsId] = useState<string | null>(null);
  const [flows, setFlows] = useState<FlowRecord[]>([]);
  const [activeFlowId, setActiveFlowId] = useState<string | null>(null);
  const [approvals, setApprovals] = useState<ApprovalRecord[]>([]);
  const [marketEntries, setMarketEntries] = useState<MarketEntry[]>([]);
  const [runtimes, setRuntimes] = useState<RuntimeInfo[]>([]);
  const [wsModalOpen, setWsModalOpen] = useState(false);
  const [newWsName, setNewWsName] = useState("");
  const [newWsPath, setNewWsPath] = useState("");
  const [banner, setBanner] = useState<string | null>(null);

  const loadBootstrap = async () => {
    if (!isTauriEnv()) {
      setBanner("当前处于浏览器静态预览态；启动 Tauri 桌面程序后将连接 Rust 核心引擎与 ZPF 插件底座。");
      return;
    }
    try {
      const [wsList, aprs, mkts, rts] = await Promise.all([
        api.listWorkspaces(),
        api.listApprovals(),
        api.marketSearch(""),
        api.probeRuntimes(),
      ]);
      setWorkspaces(wsList);
      setApprovals(aprs);
      setMarketEntries(mkts);
      setRuntimes(rts);
      if (!activeWsId && wsList[0]) {
        setActiveWsId(wsList[0].id);
      }
    } catch (e) {
      setBanner(String(e));
    }
  };

  const refreshWorkspaceFlows = async (wsId: string) => {
    if (!isTauriEnv()) return;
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
      setBanner(`[通知 · ${msg.flow_id}] ${msg.title} — ${msg.summary}`);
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

    return () => {
      active = false;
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
  const activeWs = workspaces.find((w) => w.id === activeWsId) ?? null;

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand">
          <span>ZeroFlow</span>
          <span className="badge">ZPF Core</span>
        </div>

        <div>
          <div className="nav-section-title" style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span>工作空间</span>
            <button
              className="btn"
              style={{ padding: "2px 6px", fontSize: 11 }}
              onClick={() => setWsModalOpen(true)}
            >
              <FolderPlus size={12} /> 绑定
            </button>
          </div>
          {workspaces.length === 0 ? (
            <div style={{ fontSize: 12, color: "var(--text-muted)" }}>暂未绑定目录</div>
          ) : (
            workspaces.map((ws) => (
              <button
                key={ws.id}
                className={`nav-item ${activeWsId === ws.id ? "active" : ""}`}
                onClick={() => {
                  setActiveWsId(ws.id);
                  if (tab === "flow") setTab("board");
                }}
              >
                <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                  {ws.name}
                </span>
              </button>
            ))
          )}
        </div>

        <div>
          <div className="nav-section-title">工作台导航</div>
          <button
            className={`nav-item ${tab === "board" || tab === "flow" ? "active" : ""}`}
            onClick={() => setTab("board")}
          >
            <span>
              <LayoutDashboard size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              工作空间看板
            </span>
          </button>
          <button
            className={`nav-item ${tab === "approvals" ? "active" : ""}`}
            onClick={() => setTab("approvals")}
          >
            <span>
              <CheckSquare size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              审批中心
            </span>
            {pendingCount > 0 && <span className="badge badge-warn">{pendingCount}</span>}
          </button>
          <button
            className={`nav-item ${tab === "studio" ? "active" : ""}`}
            onClick={() => setTab("studio")}
          >
            <span>
              <Workflow size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              图形编排器
            </span>
          </button>
          <button
            className={`nav-item ${tab === "market" ? "active" : ""}`}
            onClick={() => setTab("market")}
          >
            <span>
              <Store size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              工作流市场
            </span>
          </button>
          <button
            className={`nav-item ${tab === "runtimes" ? "active" : ""}`}
            onClick={() => setTab("runtimes")}
          >
            <span>
              <Cpu size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              Runtime 与插件
            </span>
          </button>
        </div>
      </aside>

      <main className="main-area">
        <header className="topbar">
          <div style={{ fontSize: 13 }}>
            {activeWs ? (
              <>
                <strong>{activeWs.name}</strong>{" "}
                <span style={{ color: "var(--text-muted)", marginLeft: 8 }}>{activeWs.root_path}</span>
              </>
            ) : (
              <span style={{ color: "var(--text-muted)" }}>未选择工作空间</span>
            )}
          </div>
          <div style={{ display: "flex", gap: 8, fontSize: 12 }}>
            <span className="badge badge-ok">零网络端口 IPC</span>
            <span className="badge">Runtimes: {runtimes.filter((r) => r.authenticated).length}/{runtimes.length}</span>
          </div>
        </header>

        <div className="content-scroll">
          {banner && (
            <div
              className="card"
              style={{
                marginBottom: 12,
                borderColor: "var(--warn)",
                fontSize: 12.5,
                display: "flex",
                justifyContent: "space-between",
                alignItems: "center",
                gap: 12,
              }}
            >
              <span>{banner}</span>
              <button
                className="btn"
                style={{ padding: "2px 8px", fontSize: 11 }}
                onClick={() => setBanner(null)}
              >
                关闭
              </button>
            </div>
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
            />
          )}

          {tab === "runtimes" && (
            <RuntimesPluginsView
              runtimes={runtimes}
              onRefresh={async () => {
                const rts = await api.probeRuntimes();
                setRuntimes(rts);
              }}
            />
          )}
        </div>
      </main>

      {wsModalOpen && (
        <div className="modal-backdrop">
          <div className="modal">
            <h3 style={{ margin: 0 }}>绑定本地工作空间目录</h3>
            <div>
              <div className="nav-section-title">工作空间名称</div>
              <input
                className="input"
                placeholder="例如: ZeroFlow 主仓库"
                value={newWsName}
                onChange={(e) => setNewWsName(e.target.value)}
              />
            </div>
            <div>
              <div className="nav-section-title">本地项目根目录</div>
              <div style={{ display: "flex", gap: 8 }}>
                <input
                  className="input"
                  placeholder="E:\projects\demo"
                  value={newWsPath}
                  onChange={(e) => setNewWsPath(e.target.value)}
                />
                <button
                  className="btn"
                  onClick={async () => {
                    const picked = await open({ directory: true, multiple: false });
                    if (typeof picked === "string") setNewWsPath(picked);
                  }}
                >
                  浏览...
                </button>
              </div>
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button className="btn" onClick={() => setWsModalOpen(false)}>
                取消
              </button>
              <button className="btn btn-primary" onClick={() => void handleBindWorkspace()}>
                确认绑定
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
