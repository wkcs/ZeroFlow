import { useMemo, useState } from "react";
import { ChevronRight, FolderKanban, Play, Plus, RefreshCw, Search } from "lucide-react";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Modal,
  Select,
  Textarea,
  ToastBanner,
} from "../components/ui";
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

const COLUMNS: Array<{
  key: string;
  title: string;
  dotColor: string;
  statuses: string[];
}> = [
  { key: "pending", title: "待启动", dotColor: "var(--zf-text-muted)", statuses: ["pending"] },
  { key: "running", title: "运行中", dotColor: "var(--zf-info)", statuses: ["running"] },
  {
    key: "waiting_approval",
    title: "待审批",
    dotColor: "var(--zf-warn)",
    statuses: ["waiting_approval"],
  },
  {
    key: "reworking",
    title: "返工 / 暂停",
    dotColor: "var(--zf-dynamic)",
    statuses: ["reworking", "paused"],
  },
  {
    key: "terminal",
    title: "已完成",
    dotColor: "var(--zf-ok)",
    statuses: ["completed", "failed", "cancelled"],
  },
];

export function KanbanBoardView({
  workspaceId,
  flows,
  marketEntries,
  onRefresh,
  onSelectFlow,
  onStartFromMarket,
}: Props) {
  const [search, setSearch] = useState("");
  const [modalOpen, setModalOpen] = useState(false);
  const [selectedMarket, setSelectedMarket] = useState(marketEntries[0]?.id ?? "");
  const [customFlowId, setCustomFlowId] = useState("");
  const [requirement, setRequirement] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const filteredFlows = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return flows;
    return flows.filter(
      (f) =>
        f.workflow_name.toLowerCase().includes(q) ||
        f.flow_id.toLowerCase().includes(q) ||
        f.workflow_id.toLowerCase().includes(q) ||
        (f.active_node_key ?? "").toLowerCase().includes(q)
    );
  }, [flows, search]);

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
      <Card style={{ maxWidth: 440, margin: "48px auto" }} padding="lg">
        <EmptyState icon={<FolderKanban size={20} />} title="绑定或选择工作空间" />
      </Card>
    );
  }

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <h2 className="zf-view-title">工作流看板</h2>
          <Badge variant="neutral" className="zf-tabular">
            {filteredFlows.length}
          </Badge>
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 210 }}>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="筛选..."
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
          </div>
          <Button variant="secondary" onClick={onRefresh}>
            <RefreshCw size={14} /> 刷新
          </Button>
          <Button
            variant="primary"
            onClick={() => {
              if (!selectedMarket && marketEntries[0]) {
                setSelectedMarket(marketEntries[0].id);
              }
              setModalOpen(true);
            }}
          >
            <Plus size={14} /> 新建
          </Button>
        </div>
      </div>

      <div className="zf-kanban-grid">
        {COLUMNS.map((col) => {
          const colFlows = filteredFlows.filter((f) => col.statuses.includes(f.status));
          return (
            <div key={col.key} className="zf-kanban-col">
              <div className="zf-kanban-col-head">
                <span className="zf-kanban-col-title">
                  <span
                    className={`zf-dot ${col.key === "running" ? "zf-dot-pulse" : ""}`}
                    style={{ background: col.dotColor }}
                  />
                  <span>{col.title}</span>
                </span>
                <Badge variant="neutral" className="zf-tabular">
                  {colFlows.length}
                </Badge>
              </div>

              <div className="zf-kanban-col-body">
                {colFlows.map((f) => (
                  <Card
                    key={f.flow_id}
                    variant="interactive"
                    padding="sm"
                    style={{ display: "flex", flexDirection: "column", gap: 6 }}
                    onClick={() => onSelectFlow(f.flow_id)}
                  >
                    <div className="zf-flow-card-meta">
                      <Badge variant="neutral" mono>
                        {f.flow_id}
                      </Badge>
                      <ChevronRight size={14} style={{ color: "var(--zf-text-faint)" }} />
                    </div>

                    <div
                      style={{
                        fontSize: "var(--zf-text-base)",
                        fontWeight: 600,
                        color: "var(--zf-text-primary)",
                        lineHeight: 1.35,
                      }}
                    >
                      {f.workflow_name}
                    </div>

                    <div
                      className="zf-mono"
                      style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                    >
                      {f.workflow_id}@{f.workflow_version}
                    </div>

                    {(f.active_node_key || f.total_reworks > 0 || f.total_human_turns > 0) && (
                      <div className="zf-flow-card-footer">
                        <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                          {f.active_node_key && (
                            <Badge variant="info" mono>
                              {f.active_node_key}
                            </Badge>
                          )}
                          {f.total_reworks > 0 && (
                            <Badge variant="warn" className="zf-tabular">
                              返工 {f.total_reworks}
                            </Badge>
                          )}
                          {f.total_human_turns > 0 && (
                            <Badge variant="neutral" className="zf-tabular">
                              人工 {f.total_human_turns}
                            </Badge>
                          )}
                        </div>
                      </div>
                    )}
                  </Card>
                ))}
              </div>
            </div>
          );
        })}
      </div>

      <Modal
        open={modalOpen}
        onClose={() => setModalOpen(false)}
        title="发起工作流"
        footer={
          <>
            <Button variant="ghost" onClick={() => setModalOpen(false)}>
              取消
            </Button>
            <Button variant="primary" loading={busy} onClick={() => void handleStart()}>
              <Play size={14} /> {busy ? "启动中..." : "启动"}
            </Button>
          </>
        }
      >
        <Field label="工作流模板">
          <Select
            value={selectedMarket}
            onChange={(e) => setSelectedMarket(e.target.value)}
          >
            {marketEntries.map((m) => (
              <option key={`${m.id}@${m.version}`} value={m.id}>
                {m.name} ({m.id}@{m.version})
              </option>
            ))}
          </Select>
        </Field>

        <Field label="Flow ID" hint="留空自动生成">
          <Input
            placeholder="20261205-001"
            value={customFlowId}
            onChange={(e) => setCustomFlowId(e.target.value)}
          />
        </Field>

        <Field label="初始输入 (requirement)">
          <Textarea
            placeholder="输入目标或约束..."
            value={requirement}
            onChange={(e) => setRequirement(e.target.value)}
          />
        </Field>

        {error && <ToastBanner tone="err">{error}</ToastBanner>}
      </Modal>
    </div>
  );
}
