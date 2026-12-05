import { useState } from "react";
import { Play, Plus, RefreshCw } from "lucide-react";
import type { FlowRecord, MarketEntry } from "../types";

interface Props {
  workspaceId: string | null;
  flows: FlowRecord[];
  marketEntries: MarketEntry[];
  onRefresh: () => void;
  onSelectFlow: (flowId: string) => void;
  onStartFromMarket: (
    marketId: string,
    version: string,
    inputs: Record<string, unknown>,
    flowId?: string
  ) => Promise<void>;
}

const COLUMNS: Array<{ key: string; title: string; statuses: string[] }> = [
  { key: "pending", title: "待启动", statuses: ["pending"] },
  { key: "running", title: "运行中", statuses: ["running"] },
  { key: "waiting_approval", title: "等待审批", statuses: ["waiting_approval"] },
  { key: "reworking", title: "返工 / 暂停", statuses: ["reworking", "paused"] },
  { key: "terminal", title: "已完成 / 失败", statuses: ["completed", "failed", "cancelled"] },
];

export function KanbanBoardView({
  workspaceId,
  flows,
  marketEntries,
  onRefresh,
  onSelectFlow,
  onStartFromMarket,
}: Props) {
  const [modalOpen, setModalOpen] = useState(false);
  const [selectedMarket, setSelectedMarket] = useState(marketEntries[0]?.id ?? "");
  const [customFlowId, setCustomFlowId] = useState("");
  const [requirement, setRequirement] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleStart = async () => {
    const chosenId = selectedMarket || marketEntries[0]?.id;
    if (!chosenId) return;
    setBusy(true);
    setError(null);
    try {
      await onStartFromMarket(
        chosenId,
        "latest",
        { requirement },
        customFlowId.trim() || undefined
      );
      setModalOpen(false);
      setRequirement("");
      setCustomFlowId("");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  if (!workspaceId) {
    return (
      <div className="card" style={{ maxWidth: 520, margin: "40px auto", textAlign: "center" }}>
        <h3>欢迎使用 ZeroFlow 动态工作流工作台</h3>
        <p style={{ color: "var(--text-muted)", fontSize: 13 }}>
          请先在左侧栏绑定一个本地项目目录作为工作空间，即可查看看板并发起工作流。
        </p>
      </div>
    );
  }

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 12, height: "100%" }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <h3 style={{ margin: 0, fontSize: 15 }}>工作流看板大盘</h3>
          <span className="badge">{flows.length} 个实例</span>
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <button className="btn" onClick={onRefresh}>
            <RefreshCw size={14} /> 刷新
          </button>
          <button
            className="btn btn-primary"
            onClick={() => {
              if (!selectedMarket && marketEntries[0]) {
                setSelectedMarket(marketEntries[0].id);
              }
              setModalOpen(true);
            }}
          >
            <Plus size={14} /> 从市场启动新工作流
          </button>
        </div>
      </div>

      <div className="kanban-grid">
        {COLUMNS.map((col) => {
          const colFlows = flows.filter((f) => col.statuses.includes(f.status));
          return (
            <div key={col.key} className="kanban-col">
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13, fontWeight: 600 }}>
                <span>{col.title}</span>
                <span className="badge">{colFlows.length}</span>
              </div>
              {colFlows.map((f) => (
                <div
                  key={f.flow_id}
                  className="card"
                  style={{ cursor: "pointer", display: "flex", flexDirection: "column", gap: 6 }}
                  onClick={() => onSelectFlow(f.flow_id)}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong style={{ fontSize: 13 }}>{f.workflow_name}</strong>
                    <span className="badge">{f.flow_id}</span>
                  </div>
                  <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                    {f.workflow_id}@{f.workflow_version}
                  </div>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap", fontSize: 11 }}>
                    {f.active_node_key && <span className="badge">活跃: {f.active_node_key}</span>}
                    {f.total_reworks > 0 && (
                      <span className="badge badge-warn">返工 {f.total_reworks}</span>
                    )}
                    {f.total_human_turns > 0 && (
                      <span className="badge">人工 {f.total_human_turns}</span>
                    )}
                  </div>
                </div>
              ))}
            </div>
          );
        })}
      </div>

      {modalOpen && (
        <div className="modal-backdrop">
          <div className="modal">
            <h3 style={{ margin: 0 }}>从工作流市场发起实例</h3>
            <div>
              <div className="nav-section-title">选择工作流模板</div>
              <select
                className="select"
                value={selectedMarket}
                onChange={(e) => setSelectedMarket(e.target.value)}
              >
                {marketEntries.map((m) => (
                  <option key={`${m.id}@${m.version}`} value={m.id}>
                    {m.name} ({m.id}@{m.version})
                  </option>
                ))}
              </select>
            </div>
            <div>
              <div className="nav-section-title">工作流编号（留空自动生成）</div>
              <input
                className="input"
                placeholder="例如: 20261205-001"
                value={customFlowId}
                onChange={(e) => setCustomFlowId(e.target.value)}
              />
            </div>
            <div>
              <div className="nav-section-title">需求或初始输入 (inputs.requirement)</div>
              <textarea
                className="textarea"
                placeholder="描述本次要交付的目标与约束..."
                value={requirement}
                onChange={(e) => setRequirement(e.target.value)}
              />
            </div>
            {error && <div style={{ color: "var(--err)", fontSize: 12 }}>{error}</div>}
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button className="btn" onClick={() => setModalOpen(false)}>
                取消
              </button>
              <button className="btn btn-primary" disabled={busy} onClick={handleStart}>
                <Play size={14} /> {busy ? "启动中..." : "创建并启动"}
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
