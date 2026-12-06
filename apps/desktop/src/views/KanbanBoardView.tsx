import { useEffect, useMemo, useState } from "react";
import {
  Archive,
  ArchiveRestore,
  ChevronRight,
  FolderKanban,
  Play,
  Plus,
  RefreshCw,
  Search,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Modal,
  SegmentedControl,
  Select,
  StatusBadge,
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

export function KanbanBoardView({
  workspaceId,
  flows,
  marketEntries,
  onRefresh,
  onSelectFlow,
  onStartFromMarket,
}: Props) {
  const [viewMode, setViewMode] = useState<"active" | "archived">("active");
  const [search, setSearch] = useState("");
  const [modalOpen, setModalOpen] = useState(false);

  const sortedMarketEntries = useMemo(() => {
    return [...marketEntries].sort((a, b) => {
      const idCmp = a.id.localeCompare(b.id);
      if (idCmp !== 0) return idCmp;
      return compareSemverDesc(a.version, b.version);
    });
  }, [marketEntries]);

  const [selectedMarketKey, setSelectedMarketKey] = useState(() =>
    sortedMarketEntries[0] ? marketOptionKey(sortedMarketEntries[0]) : ""
  );
  const [customFlowId, setCustomFlowId] = useState("");
  const [requirement, setRequirement] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<FlowRecord | null>(null);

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

  const activeFlows = useMemo(
    () => filteredFlows.filter((f) => f.status !== "archived"),
    [filteredFlows]
  );
  const archivedFlows = useMemo(
    () => filteredFlows.filter((f) => f.status === "archived"),
    [filteredFlows]
  );

  const handleStart = async () => {
    const chosenEntry =
      sortedMarketEntries.find((m) => marketOptionKey(m) === selectedMarketKey) ??
      sortedMarketEntries[0];
    if (!chosenEntry) return;
    setBusy(true);
    setError(null);
    try {
      await onStartFromMarket(
        chosenEntry.id,
        chosenEntry.version,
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

  const handleArchive = async (f: FlowRecord) => {
    if (!workspaceId) return;
    try {
      await api.archiveFlow(workspaceId, f.flow_id);
      onRefresh();
    } catch (e) {
      setError(String(e));
    }
  };

  const handleUnarchive = async (f: FlowRecord) => {
    if (!workspaceId) return;
    try {
      await api.unarchiveFlow(workspaceId, f.flow_id);
      onRefresh();
    } catch (e) {
      setError(String(e));
    }
  };

  const handleConfirmDelete = async () => {
    if (!workspaceId || !deleteTarget) return;
    try {
      await api.deleteFlow(workspaceId, deleteTarget.flow_id);
      setDeleteTarget(null);
      onRefresh();
    } catch (e) {
      setError(String(e));
      setDeleteTarget(null);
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
          <h2 className="zf-view-title">工作流</h2>
          <SegmentedControl<"active" | "archived">
            value={viewMode}
            onChange={setViewMode}
            options={[
              { value: "active", label: "活跃", count: activeFlows.length },
              { value: "archived", label: "已归档", count: archivedFlows.length },
            ]}
          />
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 200 }}>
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
              if (
                sortedMarketEntries.length > 0 &&
                !sortedMarketEntries.some((m) => marketOptionKey(m) === selectedMarketKey)
              ) {
                setSelectedMarketKey(marketOptionKey(sortedMarketEntries[0]));
              }
              setModalOpen(true);
            }}
          >
            <Plus size={14} /> 新建
          </Button>
        </div>
      </div>

      {viewMode === "active" ? (
        <div className="zf-kanban-grid">
          {COLUMNS.map((col) => {
            const colFlows = activeFlows.filter((f) => col.statuses.includes(f.status));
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
                        <div
                          style={{ display: "inline-flex", alignItems: "center", gap: 2 }}
                          onClick={(e) => e.stopPropagation()}
                        >
                          <Button
                            variant="ghost"
                            size="icon"
                            title="归档"
                            aria-label={`归档 ${f.flow_id}`}
                            onClick={() => void handleArchive(f)}
                          >
                            <Archive size={12} />
                          </Button>
                          <Button
                            variant="ghost"
                            size="icon"
                            title="删除"
                            aria-label={`删除 ${f.flow_id}`}
                            onClick={() => setDeleteTarget(f)}
                          >
                            <Trash2 size={12} />
                          </Button>
                          <ChevronRight size={14} style={{ color: "var(--zf-text-faint)" }} />
                        </div>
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
      ) : archivedFlows.length === 0 ? (
        <Card padding="lg" style={{ margin: "32px auto", maxWidth: 360 }}>
          <EmptyState icon={<Archive size={18} />} title="暂无已归档工作流" />
        </Card>
      ) : (
        <div className="zf-card-grid" style={{ overflowY: "auto", paddingBottom: 8 }}>
          {archivedFlows.map((f) => (
            <Card
              key={f.flow_id}
              variant="subtle"
              padding="md"
              style={{ display: "flex", flexDirection: "column", gap: 10 }}
            >
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                <Badge variant="neutral" mono>
                  {f.flow_id}
                </Badge>
                <StatusBadge status={f.status} />
              </div>
              <strong style={{ fontSize: "var(--zf-text-md)" }}>{f.workflow_name}</strong>
              <div className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                {f.workflow_id}@{f.workflow_version}
              </div>
              <div style={{ display: "flex", gap: 6, flexWrap: "wrap", paddingTop: 6, borderTop: "1px solid var(--zf-border-subtle)" }}>
                <Button variant="secondary" size="xs" onClick={() => onSelectFlow(f.flow_id)}>
                  查看
                </Button>
                <Button variant="outline" size="xs" onClick={() => void handleUnarchive(f)}>
                  <ArchiveRestore size={12} /> 恢复
                </Button>
                <Button variant="danger" size="xs" onClick={() => setDeleteTarget(f)}>
                  <Trash2 size={12} /> 删除
                </Button>
              </div>
            </Card>
          ))}
        </div>
      )}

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
            value={selectedMarketKey}
            onChange={(e) => setSelectedMarketKey(e.target.value)}
          >
            {sortedMarketEntries.map((m) => {
              const key = marketOptionKey(m);
              return (
                <option key={key} value={key}>
                  {m.name} ({m.id}@{m.version})
                </option>
              );
            })}
          </Select>
        </Field>

        <Field label="Flow ID" hint="留空自动生成">
          <Input
            placeholder="20261205-001"
            value={customFlowId}
            onChange={(e) => setCustomFlowId(e.target.value)}
          />
        </Field>

        <Field label="初始输入">
          <Textarea
            placeholder="输入目标或约束..."
            value={requirement}
            onChange={(e) => setRequirement(e.target.value)}
          />
        </Field>

        {error && <ToastBanner tone="err">{error}</ToastBanner>}
      </Modal>

      <Modal
        open={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        title="删除工作流"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteTarget(null)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void handleConfirmDelete()}>
              删除
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定永久删除{" "}
          <strong className="zf-mono">{deleteTarget?.flow_id}</strong>
          （{deleteTarget?.workflow_name}）？此操作不可撤销。
        </div>
      </Modal>
    </div>
  );
}
