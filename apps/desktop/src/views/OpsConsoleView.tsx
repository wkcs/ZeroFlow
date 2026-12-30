import { useCallback, useEffect, useMemo, useState } from "react";
import { OpsAuditEvolutionPane } from "../components/ops/OpsAuditEvolutionPane";
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  BarChart3,
  Bell,
  CheckCircle2,
  Clock,
  GitBranch,
  GitMerge,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Send,
  Shield,
  ShieldAlert,
  Square,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import {
  Badge,
  Button,
  Card,
  Checkbox,
  Chip,
  EmptyState,
  Field,
  Input,
  ListItem,
  PageHeader,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Select,
  StatusBadge,
  TitlebarPortal,
  toast,
} from "../components/ui";
import type {
  FlowMetricsSummary,
  FlowOverview,
  NotificationChannel,
  NotificationChannelKind,
  RuntimeView,
  WatchdogHealthItem,
  WorkspaceRecord,
  WorktreeInfo,
} from "../types";

export type OpsSection = "health" | "worktrees" | "metrics" | "audit" | "notifications";

interface Props {
  initialSection?: OpsSection;
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  flowOverviews: FlowOverview[];
  runtimeConfigs?: RuntimeView[];
  onJumpToFlowNode: (workspaceId: string, flowId: string, nodeKey?: string) => void;
  onOpenChannelSettings?: () => void;
}

const CHANNEL_KIND_OPTIONS: Array<{
  value: NotificationChannelKind;
  label: string;
  placeholder: string;
}> = [
  {
    value: "feishu",
    label: "飞书",
    placeholder: "https://open.feishu.cn/open-apis/bot/v2/hook/...",
  },
  {
    value: "dingtalk",
    label: "钉钉",
    placeholder: "https://oapi.dingtalk.com/robot/send?access_token=...",
  },
  {
    value: "wecom",
    label: "企业微信",
    placeholder: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...",
  },
  {
    value: "slack",
    label: "Slack",
    placeholder: "https://hooks.slack.com/services/...",
  },
  {
    value: "webhook",
    label: "自定义 Webhook",
    placeholder: "https://hooks.example.com/zeroflow",
  },
];

const NOTIF_EVENT_OPTIONS: Array<{ id: string; label: string }> = [
  { id: "approval", label: "待审批" },
  { id: "failed", label: "失败" },
  { id: "completed", label: "完成" },
  { id: "conflict", label: "合并冲突" },
  { id: "watchdog", label: "失活告警" },
];

const AUTONOMY_LABELS: Record<string, { label: string; variant: "neutral" | "info" | "dynamic" }> = {
  strict: { label: "严控模式", variant: "neutral" },
  standard: { label: "标准模式", variant: "info" },
  unattended_overnight: { label: "无人值守过夜", variant: "dynamic" },
};

function formatDurationMs(ms: number): string {
  if (ms < 1000) return `${ms}ms`;
  const sec = Math.round(ms / 1000);
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  return `${Math.floor(min / 60)}h ${min % 60}m`;
}

function formatDurationSec(sec: number): string {
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  return `${Math.floor(min / 60)}h ${min % 60}m`;
}

function formatTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(n);
}

export function OpsConsoleView({
  initialSection = "health",
  workspaces,
  activeWorkspaceId,
  flowOverviews,
  runtimeConfigs,
  onJumpToFlowNode,
  onOpenChannelSettings,
}: Props) {
  const [section, setSection] = useState<OpsSection>(initialSection);

  // 1. Watchdog Health state
  const [healthItems, setHealthItems] = useState<WatchdogHealthItem[]>([]);
  const [loadingHealth, setLoadingHealth] = useState(false);

  // 2. Worktrees state
  const [wtWsId, setWtWsId] = useState<string>(activeWorkspaceId ?? workspaces[0]?.id ?? "");
  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const [loadingWt, setLoadingWt] = useState(false);
  const [mergeTargetBranch, setMergeTargetBranch] = useState<string>("main");
  const [busyWtPath, setBusyWtPath] = useState<string | null>(null);

  // 3. Engineering Metrics state
  const [metricsFlowId, setMetricsFlowId] = useState<string>("all");
  const [metrics, setMetrics] = useState<FlowMetricsSummary | null>(null);
  const [loadingMetrics, setLoadingMetrics] = useState(false);

  // 4. External Notification Channels state
  const [channels, setChannels] = useState<NotificationChannel[]>([]);
  const [selectedChId, setSelectedChId] = useState<string | null>(null);
  const [chName, setChName] = useState("");
  const [chKind, setChKind] = useState<NotificationChannelKind>("feishu");
  const [chUrl, setChUrl] = useState("");
  const [chSecret, setChSecret] = useState("");
  const [chEnabled, setChEnabled] = useState(true);
  const [chEvents, setChEvents] = useState<string[]>(["approval", "failed", "completed"]);
  const [savingCh, setSavingCh] = useState(false);
  const [testingChId, setTestingChId] = useState<string | null>(null);

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection]);

  useEffect(() => {
    // 项目被删除后自动切换到剩余的首个项目，避免继续查询已失效的 workspace
    if (wtWsId && workspaces.some((w) => w.id === wtWsId)) return;
    if (workspaces[0]) setWtWsId(workspaces[0].id);
    else if (wtWsId) setWtWsId("");
  }, [workspaces, wtWsId]);

  const loadHealth = useCallback(async () => {
    setLoadingHealth(true);
    try {
      const list = await api.listWatchdogHealth();
      setHealthItems(list);
    } catch (e) {
      toast.err(`刷新健康状态失败：${String(e)}`);
    } finally {
      setLoadingHealth(false);
    }
  }, []);

  const loadWorktrees = useCallback(async (wsId: string) => {
    if (!wsId) {
      setWorktrees([]);
      return;
    }
    setLoadingWt(true);
    try {
      const list = await api.listWorkspaceWorktrees(wsId);
      setWorktrees(list);
      const mainWt = list.find((w) => w.is_main);
      if (mainWt?.branch && mainWt.branch !== "(detached)") {
        setMergeTargetBranch(mainWt.branch);
      }
    } catch (e) {
      toast.err(`扫描 Git Worktree 失败：${String(e)}`);
    } finally {
      setLoadingWt(false);
    }
  }, []);

  const loadMetrics = useCallback(async (fid: string) => {
    setLoadingMetrics(true);
    try {
      const res = await api.getMetricsSummary(fid === "all" ? null : fid);
      setMetrics(res);
    } catch (e) {
      toast.err(`加载工程度量失败：${String(e)}`);
    } finally {
      setLoadingMetrics(false);
    }
  }, []);

  const loadChannels = useCallback(async () => {
    try {
      const list = await api.listNotificationChannels();
      setChannels(list);
    } catch (e) {
      toast.err(`加载出站 Webhook 失败：${String(e)}`);
    }
  }, []);

  useEffect(() => {
    if (section === "health") {
      void loadHealth();
      const timer = window.setInterval(() => void loadHealth(), 5000);
      let unlisten: (() => void) | null = null;
      void subscribeTauriEvent("zeroflow://flow-updated", () => {
        void loadHealth();
      }).then((fn) => {
        unlisten = fn;
      });
      return () => {
        window.clearInterval(timer);
        unlisten?.();
      };
    }
    if (section === "worktrees" && wtWsId) {
      void loadWorktrees(wtWsId);
    }
    if (section === "metrics") {
      void loadMetrics(metricsFlowId);
    }
    if (section === "notifications") {
      void loadChannels();
    }
  }, [section, wtWsId, metricsFlowId, loadHealth, loadWorktrees, loadMetrics, loadChannels]);

  const selectChannelForEdit = (ch: NotificationChannel | null) => {
    if (!ch) {
      setSelectedChId(null);
      setChName("");
      setChKind("feishu");
      setChUrl("");
      setChSecret("");
      setChEnabled(true);
      setChEvents(["approval", "failed", "completed"]);
      return;
    }
    setSelectedChId(ch.id);
    setChName(ch.name);
    setChKind(ch.kind);
    setChUrl(ch.webhook_url);
    setChSecret(ch.secret ?? "");
    setChEnabled(ch.enabled);
    setChEvents(ch.events.length > 0 ? ch.events : ["approval", "failed"]);
  };

  const handleSaveChannel = async () => {
    if (!chName.trim() || !chUrl.trim()) {
      toast.warn("请填写通道名称和 Webhook URL");
      return;
    }
    setSavingCh(true);
    try {
      const saved = await api.saveNotificationChannel({
        id: selectedChId,
        name: chName.trim(),
        kind: chKind,
        webhook_url: chUrl.trim(),
        secret: chSecret.trim() || null,
        enabled: chEnabled,
        events: chEvents,
      });
      await loadChannels();
      setSelectedChId(saved.id);
      toast.ok(`已保存通知通道「${saved.name}」`);
    } catch (e) {
      toast.err(`保存通道失败：${String(e)}`);
    } finally {
      setSavingCh(false);
    }
  };

  const handleTestChannel = async (id: string) => {
    setTestingChId(id);
    try {
      const res = await api.testNotificationChannel(id);
      if (res.ok) {
        toast.ok(res.message);
      } else {
        toast.err(res.message);
      }
    } catch (e) {
      toast.err(`测试发送失败：${String(e)}`);
    } finally {
      setTestingChId(null);
    }
  };

  const handleMergeWorktree = async (wt: WorktreeInfo) => {
    if (!wtWsId) return;
    setBusyWtPath(wt.path);
    try {
      const res = await api.mergeWorktree(wtWsId, wt.path, mergeTargetBranch || "main");
      if (res.merged) {
        toast.ok(res.message);
      } else {
        toast.warn(
          `${res.message}${res.conflict_files.length > 0 ? `（冲突文件: ${res.conflict_files.join(", ")}）` : ""}`
        );
      }
      await loadWorktrees(wtWsId);
    } catch (e) {
      toast.err(`合入分支失败：${String(e)}`);
    } finally {
      setBusyWtPath(null);
    }
  };

  const handleRemoveWorktree = async (wt: WorktreeInfo, force = false) => {
    if (!wtWsId) return;
    setBusyWtPath(wt.path);
    try {
      await api.removeWorktree(wtWsId, wt.path, force);
      toast.ok(`已清理 Worktree：${wt.branch || wt.path}`);
      await loadWorktrees(wtWsId);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyWtPath(null);
    }
  };

  const maxRuntimeRuns = useMemo(
    () => Math.max(1, ...(metrics?.by_runtime.map((r) => r.runs) ?? [1])),
    [metrics]
  );

  // 识别最近记录中是否存在按文本长度粗略估算的 Token 用量
  const hasEstimatedTokens = useMemo(
    () => Boolean(metrics?.recent.some((r) => r.tokens_estimated)),
    [metrics]
  );

  const estimatedRuntimeKeys = useMemo(() => {
    const set = new Set<string>();
    for (const r of metrics?.recent ?? []) {
      if (r.tokens_estimated) {
        set.add(`${r.runtime_id}::${r.model_id ?? "default"}`);
      }
    }
    return set;
  }, [metrics]);

  // 将 runtime_id + model_id 映射到探测缓存中的友好展示名（如 DeepSeek-Flash · Qoder）
  const modelDisplayNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const rt of runtimeConfigs ?? []) {
      for (const m of rt.scan?.models ?? []) {
        const display = m.display_name?.trim();
        if (m.id && display) {
          map.set(`${rt.runtime_id}::${m.id}`, display);
        }
      }
    }
    return map;
  }, [runtimeConfigs]);

  const resolveModelLabel = useCallback(
    (runtimeId: string, modelId: string) =>
      modelDisplayNameMap.get(`${runtimeId}::${modelId}`) ?? modelId,
    [modelDisplayNameMap]
  );

  const enabledChannelsCount = channels.filter((c) => c.enabled).length;

  return (
    <div className={section === "notifications" ? "zf-ops-root is-full-bleed" : "zf-ops-root"}>
      {/* 单行工具栏上移融入窗口顶栏 */}
      <TitlebarPortal>
        <div className="zf-titlebar-page-bar" data-tauri-drag-region>
          <PageHeader
            left={
              <SegmentedControl<OpsSection>
                size="sm"
                value={section}
                onChange={setSection}
                options={[
                  {
                    value: "health",
                    label: "运行健康",
                    icon: <Activity size={13} strokeWidth={1.5} />,
                    count: healthItems.length > 0 ? healthItems.length : undefined,
                  },
                  { value: "worktrees", label: "Worktree", icon: <GitBranch size={13} strokeWidth={1.5} /> },
                  { value: "metrics", label: "工程度量", icon: <BarChart3 size={13} strokeWidth={1.5} /> },
                  { value: "audit", label: "审计与演化", icon: <ShieldAlert size={13} strokeWidth={1.5} /> },
                  {
                    value: "notifications",
                    label: "出站 Webhook",
                    icon: <Bell size={13} strokeWidth={1.5} />,
                    count: enabledChannelsCount > 0 ? enabledChannelsCount : undefined,
                  },
                ]}
              />
            }
            right={
              <>
                {section === "health" && (
                  <Button
                    variant="ghost"
                    size="icon"
                    disabled={loadingHealth}
                    title="刷新（每 5 秒自动同步）"
                    aria-label="刷新"
                    onClick={() => void loadHealth()}
                  >
                    <RefreshCw size={14} strokeWidth={1.5} className={loadingHealth ? "zf-spin" : ""} />
                  </Button>
                )}

                {section === "worktrees" && (
                  <>
                    <div style={{ width: 156 }}>
                      <Select size="sm" value={wtWsId} onChange={(e) => setWtWsId(e.target.value)}>
                        {workspaces.map((w) => (
                          <option key={w.id} value={w.id}>
                            {w.name}
                          </option>
                        ))}
                      </Select>
                    </div>
                    <div style={{ width: 112 }}>
                      <Input
                        value={mergeTargetBranch}
                        onChange={(e) => setMergeTargetBranch(e.target.value)}
                        placeholder="目标分支"
                        style={{ height: 26, fontSize: "var(--zf-text-xs)" }}
                      />
                    </div>
                    <Button
                      variant="ghost"
                      size="icon"
                      disabled={loadingWt || !wtWsId}
                      title="扫描 Worktree"
                      aria-label="扫描"
                      onClick={() => void loadWorktrees(wtWsId)}
                    >
                      <RefreshCw size={14} strokeWidth={1.5} className={loadingWt ? "zf-spin" : ""} />
                    </Button>
                  </>
                )}

                {section === "metrics" && (
                  <>
                    <div style={{ width: 220 }}>
                      <Select size="sm" value={metricsFlowId} onChange={(e) => setMetricsFlowId(e.target.value)}>
                        <option value="all">全部项目聚合</option>
                        {flowOverviews.map((o) => (
                          <option key={o.flow.flow_id} value={o.flow.flow_id}>
                            {o.workspace_name} · {o.flow.workflow_name}
                          </option>
                        ))}
                      </Select>
                    </div>
                    <Button
                      variant="ghost"
                      size="icon"
                      disabled={loadingMetrics}
                      title="刷新度量"
                      aria-label="刷新"
                      onClick={() => void loadMetrics(metricsFlowId)}
                    >
                      <RefreshCw size={14} strokeWidth={1.5} className={loadingMetrics ? "zf-spin" : ""} />
                    </Button>
                  </>
                )}

                {section === "notifications" && selectedChId !== null && (
                  <Button variant="secondary" size="sm" onClick={() => selectChannelForEdit(null)}>
                    <Plus size={13} strokeWidth={1.5} /> 新建通道
                  </Button>
                )}
              </>
            }
          />
        </div>
      </TitlebarPortal>

      {/* Tab 1: 运行健康 */}
      {section === "health" && (
        <div className="zf-ops-list-stream">
          {healthItems.length === 0 ? (
            <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
              <EmptyState
                icon={<CheckCircle2 size={20} strokeWidth={1.5} />}
                title="暂无异常节点"
                description="所有运行中的工作流状态正常。"
              />
            </Card>
          ) : (
            healthItems.map((item) => {
              const prof = AUTONOMY_LABELS[item.autonomy_profile] ?? AUTONOMY_LABELS.standard;
              return (
                <Card key={`${item.flow_id}::${item.node_key}`} padding="none" className="zf-ops-health-card">
                  <div className="zf-ops-health-head">
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                      <StatusBadge status={item.status} />
                      <strong>{item.node_title}</strong>
                      <code className="zf-inline-code">{item.node_key}</code>
                      <Badge variant={prof.variant}>
                        <Shield size={10} /> {prof.label}
                      </Badge>
                      <Badge
                        variant="neutral"
                        title={
                          item.model_id
                            ? `${item.runtime_id} · ${item.model_id}`
                            : item.runtime_id
                        }
                      >
                        <span className="zf-mono">{item.runtime_id}</span>
                        {item.model_id
                          ? ` · ${resolveModelLabel(item.runtime_id, item.model_id)}`
                          : ""}
                      </Badge>
                    </div>

                    <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => onJumpToFlowNode(item.workspace_id, item.flow_id, item.node_key)}
                      >
                        <ArrowUpRight size={12} strokeWidth={1.5} /> 定位节点
                      </Button>
                      {["running", "expanding", "verifying"].includes(item.status) && (
                        <Button
                          variant="danger"
                          size="sm"
                          onClick={async () => {
                            await api.interruptNode(item.workspace_id, item.flow_id, item.node_key);
                            toast.info(`已中止节点 ${item.node_title}`);
                            await loadHealth();
                          }}
                        >
                          <Square size={10} fill="currentColor" /> 中止
                        </Button>
                      )}
                      {["interrupted", "failed", "blocked"].includes(item.status) && (
                        <Button
                          variant="primary"
                          size="sm"
                          onClick={async () => {
                            await api.recoverFlow(item.workspace_id, item.flow_id);
                            toast.ok(`已对 ${item.flow_id} 执行断点恢复`);
                            await loadHealth();
                          }}
                        >
                          <RotateCcw size={12} strokeWidth={1.5} /> 恢复
                        </Button>
                      )}
                    </div>
                  </div>

                  <div className="zf-ops-health-meta">
                    <span>
                      {item.workspace_name} · {item.workflow_name}
                    </span>
                    <span className="zf-mono zf-tabular">
                      第 {item.attempts} 次 · 返工 {item.rework_count} ·{" "}
                      {["running", "expanding", "verifying", "waiting_children"].includes(
                        item.status
                      )
                        ? "已运行"
                        : "耗时"}{" "}
                      {formatDurationSec(item.elapsed_secs)}
                    </span>
                  </div>
                </Card>
              );
            })
          )}
        </div>
      )}

      {/* Tab 2: Worktree 池 */}
      {section === "worktrees" && (
        <div className="zf-ops-list-stream">
          {worktrees.length === 0 ? (
            <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
              <EmptyState
                icon={<GitBranch size={20} strokeWidth={1.5} />}
                title="暂无隔离 Worktree"
                description="并行任务开启隔离模式后会在此列出。"
              />
            </Card>
          ) : (
            worktrees.map((wt) => (
              <Card key={wt.path} padding="none" className="zf-ops-wt-card">
                <div className="zf-ops-health-head">
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                    <Badge variant={wt.is_main ? "accent" : wt.is_zeroflow ? "dynamic" : "neutral"}>
                      {wt.is_main ? "主工作区" : wt.is_zeroflow ? "隔离区" : "外部"}
                    </Badge>
                    <strong className="zf-mono">{wt.branch || "(detached)"}</strong>
                    <code className="zf-inline-code">{wt.head_oid}</code>
                    {wt.ahead_commits > 0 && (
                      <Badge variant="ok" mono>
                        +{wt.ahead_commits}
                      </Badge>
                    )}
                    {wt.dirty_files_count > 0 && (
                      <Badge variant="warn" mono>
                        {wt.dirty_files_count} 未提交
                      </Badge>
                    )}
                    {wt.has_conflict && (
                      <Badge variant="err">
                        <AlertTriangle size={10} /> 冲突
                      </Badge>
                    )}
                  </div>

                  {!wt.is_main && (
                    <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                      {wt.flow_id && (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => onJumpToFlowNode(wt.workspace_id, wt.flow_id!)}
                        >
                          <ArrowUpRight size={12} strokeWidth={1.5} /> 查看
                        </Button>
                      )}
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={busyWtPath === wt.path}
                        onClick={() => void handleMergeWorktree(wt)}
                      >
                        <GitMerge size={12} strokeWidth={1.5} /> 合入 {mergeTargetBranch || "main"}
                      </Button>
                      <Button
                        variant="danger"
                        size="sm"
                        disabled={busyWtPath === wt.path}
                        onClick={() => void handleRemoveWorktree(wt, wt.dirty_files_count > 0)}
                      >
                        <Trash2 size={12} strokeWidth={1.5} /> {wt.dirty_files_count > 0 ? "强制清理" : "释放"}
                      </Button>
                    </div>
                  )}
                </div>

                <div className="zf-mono zf-text-2xs zf-text-muted">{wt.path}</div>

                {wt.dirty_preview.length > 0 && (
                  <pre className="zf-ops-dirty-pre">{wt.dirty_preview.join("\n")}</pre>
                )}
              </Card>
            ))
          )}
        </div>
      )}

      {/* Tab 3: 工程度量与成本 */}
      {section === "metrics" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0, overflowY: "auto" }}>
          {metrics && (
            <>
              <Card padding="none" radius="lg" className="zf-telemetry-strip">
                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">一次通过率</span>
                  <div className="zf-tower-kpi-row">
                    <strong className="zf-tower-kpi-val zf-tabular" style={{ color: "var(--zf-ok-fg)" }}>
                      {metrics.first_pass_rate.toFixed(1)}%
                    </strong>
                    <span className="zf-tower-kpi-sub zf-tabular">
                      {metrics.total_runs} 次执行 · {metrics.failed_runs} 失败
                    </span>
                  </div>
                </div>

                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">平均节点耗时</span>
                  <div className="zf-tower-kpi-row">
                    <strong className="zf-tower-kpi-val zf-tabular">
                      {formatDurationMs(metrics.avg_node_duration_ms)}
                    </strong>
                    <span className="zf-tower-kpi-sub zf-tabular">
                      总耗时 {formatDurationMs(metrics.total_duration_ms)}
                    </span>
                  </div>
                </div>

                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">重试 / 返工</span>
                  <div className="zf-tower-kpi-row">
                    <strong className="zf-tower-kpi-val zf-tabular">
                      {metrics.total_retries} / {metrics.total_reworks}
                    </strong>
                    <span className="zf-tower-kpi-sub zf-tabular">
                      降级 {metrics.total_fallbacks} 次
                    </span>
                  </div>
                </div>

                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">估算成本</span>
                  <div className="zf-tower-kpi-row">
                    <strong className="zf-tower-kpi-val zf-tabular">
                      ${metrics.total_estimated_cost_usd.toFixed(3)}
                    </strong>
                    <span className="zf-tower-kpi-sub zf-tabular">
                      输入 {formatTokens(metrics.total_input_tokens)} · 输出 {formatTokens(metrics.total_output_tokens)}
                      {hasEstimatedTokens && (
                        <span
                          style={{ color: "var(--zf-text-muted)", marginLeft: 4 }}
                          title="部分或全部运行时未上报真实 Token 用量，当前数值按文本长度粗略估算"
                        >
                          （含估算）
                        </span>
                      )}
                    </span>
                  </div>
                </div>
              </Card>

              <div className="zf-ops-metrics-grid">
                <Panel>
                  <PanelHeader title="运行时与模型分布" icon={<BarChart3 size={14} strokeWidth={1.5} />} />
                  <PanelBody style={{ gap: 8 }}>
                    {metrics.by_runtime.length === 0 ? (
                      <div className="zf-text-xs zf-text-muted">暂无记录</div>
                    ) : (
                      metrics.by_runtime.map((b, idx) => {
                        const pct = Math.max(8, Math.round((b.runs / maxRuntimeRuns) * 100));
                        const isLead = idx === 0 || b.runs === maxRuntimeRuns;
                        const modelLabel = resolveModelLabel(b.runtime_id, b.model_id);
                        return (
                          <div key={`${b.runtime_id}:${b.model_id}`} className="zf-ops-dist-row">
                            <div className="zf-ops-dist-head">
                              <span
                                className="zf-text-xs"
                                title={
                                  modelLabel !== b.model_id
                                    ? `${b.runtime_id} · ${b.model_id}`
                                    : undefined
                                }
                              >
                                <span className="zf-mono">{b.runtime_id}</span> ·{" "}
                                <strong>{modelLabel}</strong>
                              </span>
                              <span className="zf-mono zf-text-2xs zf-text-muted zf-tabular">
                                {b.runs} 次 · {formatTokens(b.total_tokens)} tok · ${b.estimated_cost_usd.toFixed(3)}
                                {estimatedRuntimeKeys.has(`${b.runtime_id}::${b.model_id}`) && (
                                  <span
                                    style={{ color: "var(--zf-text-muted)" }}
                                    title="该运行时未上报真实 Token 用量，当前数值按文本长度粗略估算"
                                  >
                                    {" "}
                                    · 估算
                                  </span>
                                )}
                              </span>
                            </div>
                            <div className="zf-ops-bar-track">
                              <div
                                className={`zf-ops-bar-fill ${isLead ? "is-accent" : "is-muted-bar"}`}
                                style={{ width: `${pct}%` }}
                              />
                            </div>
                          </div>
                        );
                      })
                    )}
                  </PanelBody>
                </Panel>

                <Panel>
                  <PanelHeader title="节点耗时排行" icon={<Clock size={14} strokeWidth={1.5} />} />
                  <PanelBody style={{ gap: 6 }}>
                    {metrics.by_node.length === 0 ? (
                      <div className="zf-text-xs zf-text-muted">暂无记录</div>
                    ) : (
                      metrics.by_node.slice(0, 8).map((n) => (
                        <div key={n.node_key} className="zf-ops-node-row">
                          <code className="zf-inline-code">{n.node_key}</code>
                          <span className="zf-mono zf-text-2xs zf-text-muted zf-tabular">
                            均耗 {formatDurationMs(n.avg_duration_ms)} · {n.runs} 次
                            {n.total_retries > 0 ? ` · 重试 ${n.total_retries}` : ""}
                            {n.failures > 0 ? ` · 失败 ${n.failures}` : ""}
                          </span>
                        </div>
                      ))
                    )}
                  </PanelBody>
                </Panel>
              </div>
            </>
          )}
        </div>
      )}

      {/* Tab 4: 审计与演化（v7.0） */}
      {section === "audit" && (
        <OpsAuditEvolutionPane
          workspaces={workspaces}
          activeWorkspaceId={activeWorkspaceId}
          flowOverviews={flowOverviews}
          runtimeConfigs={runtimeConfigs}
        />
      )}

      {/* Tab 5: 出站 Webhook（纯单向事件推送与第三方系统集成） */}
      {section === "notifications" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)" }}>
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 12,
              padding: "10px 14px",
              borderRadius: "var(--zf-radius-lg)",
              border: "1px solid var(--zf-border-subtle)",
              background: "var(--zf-bg-surface)",
              fontSize: "var(--zf-text-xs)",
              color: "var(--zf-text-secondary)",
            }}
          >
            <span>
              纯单向事件推送与第三方系统集成（零 Token、无需企业自建应用，适合群 Webhook 与 HMAC 回调）；如需飞书双向对话、交互审批卡片与拉群，请前往「设置 → IM 通道与配对」。
            </span>
            {onOpenChannelSettings && (
              <Button variant="secondary" size="sm" onClick={onOpenChannelSettings}>
                前往 IM 通道与配对
              </Button>
            )}
          </div>
        <div className="zf-config-split">
          <Panel>
            <PanelHeader title="已配置 Webhook" icon={<Bell size={14} strokeWidth={1.5} />} />
            <PanelBody className="zf-market-list-body">
              {channels.length === 0 ? (
                <EmptyState
                  icon={<Bell size={18} strokeWidth={1.5} />}
                  title="暂未配置出站 Webhook"
                  description="用于单向事件推送与第三方系统集成（飞书/钉钉/企微群 Webhook、Slack、通用 HMAC Webhook），无需企业自建应用。"
                />
              ) : (
                channels.map((ch) => (
                  <ListItem
                    key={ch.id}
                    bordered
                    selected={selectedChId === ch.id}
                    onClick={() => selectChannelForEdit(ch)}
                    title={ch.name}
                    subtitle={
                      <span className="zf-text-2xs zf-text-muted">
                        {ch.events.length > 0 ? `${ch.events.length} 类订阅事件` : "全部事件"}
                      </span>
                    }
                    trailing={
                      <Badge variant={ch.enabled ? "ok" : "neutral"} dot>
                        {ch.enabled ? "已启用" : "已停用"}
                      </Badge>
                    }
                    tags={
                      <Badge variant="accent" mono>
                        {ch.kind}
                      </Badge>
                    }
                  />
                ))
              )}
            </PanelBody>
          </Panel>

          <Panel>
            <PanelHeader
              title={selectedChId ? "编辑出站 Webhook" : "新建出站 Webhook"}
              icon={<Send size={14} strokeWidth={1.5} />}
              actions={
                selectedChId ? (
                  <div style={{ display: "inline-flex", gap: 6 }}>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={testingChId === selectedChId}
                      onClick={() => void handleTestChannel(selectedChId)}
                    >
                      <Send size={12} strokeWidth={1.5} /> {testingChId === selectedChId ? "发送中…" : "测试推送"}
                    </Button>
                    <Button
                      variant="danger"
                      size="sm"
                      onClick={async () => {
                        await api.deleteNotificationChannel(selectedChId);
                        await loadChannels();
                        selectChannelForEdit(null);
                        toast.info("已删除出站 Webhook");
                      }}
                    >
                      <Trash2 size={12} strokeWidth={1.5} /> 删除
                    </Button>
                  </div>
                ) : undefined
              }
            />
            <PanelBody style={{ gap: 12 }}>
              <div className="zf-form-grid-2">
                <Field label="名称">
                  <Input
                    value={chName}
                    onChange={(e) => setChName(e.target.value)}
                    placeholder="研发值守飞书群"
                  />
                </Field>
                <Field label="平台">
                  <Select
                    value={chKind}
                    onChange={(e) => setChKind(e.target.value as NotificationChannelKind)}
                  >
                    {CHANNEL_KIND_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </Select>
                </Field>
              </div>

              <Field label="Webhook URL">
                <Input
                  value={chUrl}
                  onChange={(e) => setChUrl(e.target.value)}
                  placeholder={
                    CHANNEL_KIND_OPTIONS.find((o) => o.value === chKind)?.placeholder ??
                    "https://..."
                  }
                />
              </Field>

              <Field label="签名密钥" hint="可选">
                <Input
                  type="password"
                  value={chSecret}
                  onChange={(e) => setChSecret(e.target.value)}
                  placeholder="留空不启用 HMAC 签名"
                />
              </Field>

              <Field
                label="订阅事件"
                hint="若同一飞书群已接入助手交互卡片，建议取消勾选“待审批”避免重复推送"
              >
                <div className="zf-studio-toggle-chips">
                  {NOTIF_EVENT_OPTIONS.map((ev) => {
                    const active = chEvents.includes(ev.id);
                    return (
                      <Chip
                        key={ev.id}
                        active={active}
                        onClick={() =>
                          setChEvents((prev) =>
                            active ? prev.filter((x) => x !== ev.id) : [...prev, ev.id]
                          )
                        }
                      >
                        {ev.label}
                      </Chip>
                    );
                  })}
                </div>
              </Field>

              <Checkbox
                checked={chEnabled}
                onChange={setChEnabled}
                label="启用此 Webhook"
              />
            </PanelBody>
            <PanelFooter>
              <div />
              <Button variant="primary" size="md" disabled={savingCh} onClick={() => void handleSaveChannel()}>
                <Save size={14} strokeWidth={1.5} /> {savingCh ? "保存中…" : "保存"}
              </Button>
            </PanelFooter>
          </Panel>
        </div>
        </div>
      )}
    </div>
  );
}
