import { useCallback, useEffect, useMemo, useState } from "react";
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
  HeartPulse,
  Plus,
  RefreshCw,
  RotateCcw,
  Save,
  Send,
  Shield,
  Square,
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
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  StatusBadge,
  toast,
} from "../components/ui";
import type {
  FlowMetricsSummary,
  FlowOverview,
  NotificationChannel,
  NotificationChannelKind,
  WatchdogHealthItem,
  WorkspaceRecord,
  WorktreeInfo,
} from "../types";

export type OpsSection = "health" | "worktrees" | "metrics" | "notifications";

interface Props {
  initialSection?: OpsSection;
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  flowOverviews: FlowOverview[];
  onJumpToFlowNode: (workspaceId: string, flowId: string, nodeKey?: string) => void;
}

const CHANNEL_KIND_OPTIONS: Array<{
  value: NotificationChannelKind;
  label: string;
  placeholder: string;
}> = [
  {
    value: "feishu",
    label: "飞书机器人 (Feishu)",
    placeholder: "https://open.feishu.cn/open-apis/bot/v2/hook/...",
  },
  {
    value: "dingtalk",
    label: "钉钉机器人 (DingTalk)",
    placeholder: "https://oapi.dingtalk.com/robot/send?access_token=...",
  },
  {
    value: "wecom",
    label: "企业微信 (WeCom)",
    placeholder: "https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=...",
  },
  {
    value: "slack",
    label: "Slack Incoming Webhook",
    placeholder: "https://hooks.slack.com/services/...",
  },
  {
    value: "webhook",
    label: "通用 Webhook (JSON + HMAC)",
    placeholder: "https://hooks.example.com/zeroflow",
  },
];

const NOTIF_EVENT_OPTIONS: Array<{ id: string; label: string }> = [
  { id: "approval", label: "等待人工审批 / PlanGate / 评审" },
  { id: "failed", label: "节点或工作流失败" },
  { id: "completed", label: "工作流完成" },
  { id: "conflict", label: "Worktree 合并冲突" },
  { id: "watchdog", label: "Watchdog 语义失活告警" },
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
  onJumpToFlowNode,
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
    if (!wtWsId && workspaces[0]) setWtWsId(workspaces[0].id);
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
      toast.err(`加载外部告警通道失败：${String(e)}`);
    }
  }, []);

  useEffect(() => {
    if (section === "health") {
      void loadHealth();
      const timer = window.setInterval(() => void loadHealth(), 5000);
      return () => window.clearInterval(timer);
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

  return (
    <div className="zf-ops-root">
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <HeartPulse size={17} style={{ color: "var(--zf-ok)" }} />
          <h2 className="zf-view-title">长时运维与工程度量</h2>
          <Badge variant={healthItems.length > 0 ? "info" : "neutral"} className="zf-tabular">
            {healthItems.length} 活跃/异常观测点
          </Badge>
        </div>

        <div className="zf-view-actions">
          <SegmentedControl<OpsSection>
            value={section}
            onChange={setSection}
            options={[
              { value: "health", label: "看门狗健康", icon: <Activity size={13} /> },
              { value: "worktrees", label: "Worktree 池", icon: <GitBranch size={13} /> },
              { value: "metrics", label: "度量与成本", icon: <BarChart3 size={13} /> },
              {
                value: "notifications",
                label: "外部告警",
                icon: <Bell size={13} />,
                count: channels.filter((c) => c.enabled).length || undefined,
              },
            ]}
          />
        </div>
      </div>

      {/* Tab 1: Watchdog 实时健康监控 */}
      {section === "health" && (
        <Panel style={{ flex: 1, minHeight: 0 }}>
          <PanelHeader
            title="Watchdog 实时语义心跳与断点恢复台"
            icon={<HeartPulse size={14} style={{ color: "var(--zf-ok)" }} />}
            actions={
              <Button variant="ghost" size="xs" disabled={loadingHealth} onClick={() => void loadHealth()}>
                <RefreshCw size={12} className={loadingHealth ? "zf-spin" : ""} /> 刷新（每 5s 自动同步）
              </Button>
            }
          />
          <PanelBody style={{ gap: 10 }}>
            {healthItems.length === 0 ? (
              <EmptyState
                icon={<CheckCircle2 size={20} />}
                title="所有托管工程工作流健康平稳"
                description="当前没有正在超时、阻塞、中断或失败的节点。当有工作流运行时，这里会实时展示每个执行单元的耗时与 Watchdog 语义失活水位。"
              />
            ) : (
              healthItems.map((item) => {
                const ratio = Math.min(
                  100,
                  Math.round((item.elapsed_secs / Math.max(30, item.stall_timeout_secs)) * 100)
                );
                const tone =
                  item.status === "failed" || item.status === "interrupted" || ratio >= 90
                    ? "is-err"
                    : ratio >= 65 || item.status.includes("waiting")
                    ? "is-warn"
                    : "is-ok";
                const prof = AUTONOMY_LABELS[item.autonomy_profile] ?? AUTONOMY_LABELS.standard;
                return (
                  <Card key={`${item.flow_id}::${item.node_key}`} variant="subtle" padding="sm" className="zf-ops-health-card">
                    <div className="zf-ops-health-head">
                      <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                        <StatusBadge status={item.status} />
                        <strong>{item.node_title}</strong>
                        <code className="zf-inline-code">{item.node_key}</code>
                        <Badge variant={prof.variant}>
                          <Shield size={10} /> {prof.label}
                        </Badge>
                        <Badge variant="neutral" mono>
                          {item.runtime_id}
                          {item.model_id ? ` · ${item.model_id}` : ""}
                        </Badge>
                      </div>

                      <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                        <Button
                          variant="secondary"
                          size="xs"
                          onClick={() => onJumpToFlowNode(item.workspace_id, item.flow_id, item.node_key)}
                        >
                          <ArrowUpRight size={11} /> 定位画布
                        </Button>
                        {["running", "expanding", "verifying"].includes(item.status) && (
                          <Button
                            variant="danger"
                            size="xs"
                            onClick={async () => {
                              await api.interruptNode(item.workspace_id, item.flow_id, item.node_key);
                              toast.info(`已中止节点 ${item.node_title}`);
                              await loadHealth();
                            }}
                          >
                            <Square size={10} fill="currentColor" /> 中止
                          </Button>
                        )}
                        {["interrupted", "failed"].includes(item.status) && (
                          <Button
                            variant="primary"
                            size="xs"
                            onClick={async () => {
                              await api.recoverFlow(item.workspace_id, item.flow_id);
                              toast.ok(`已对 ${item.flow_id} 执行断点恢复`);
                              await loadHealth();
                            }}
                          >
                            <RotateCcw size={11} /> 断点续跑
                          </Button>
                        )}
                      </div>
                    </div>

                    <div className="zf-ops-health-meta">
                      <span>
                        {item.workspace_name} · {item.workflow_name} ({item.flow_id})
                      </span>
                      <span className="zf-mono zf-tabular">
                        尝试 #{item.attempts} · 返工 {item.rework_count} · 耗时 {formatDurationSec(item.elapsed_secs)} / Watchdog 上限 {formatDurationSec(item.stall_timeout_secs)}
                      </span>
                    </div>

                    <div className="zf-ops-bar-track">
                      <div className={`zf-ops-bar-fill ${tone}`} style={{ width: `${Math.max(4, ratio)}%` }} />
                    </div>
                  </Card>
                );
              })
            )}
          </PanelBody>
        </Panel>
      )}

      {/* Tab 2: Git Worktree 生命周期台 */}
      {section === "worktrees" && (
        <Panel style={{ flex: 1, minHeight: 0 }}>
          <PanelHeader
            title="Git Worktree 隔离工作区生命周期管理台"
            icon={<GitBranch size={14} style={{ color: "var(--zf-info)" }} />}
            actions={
              <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                <Select
                  value={wtWsId}
                  onChange={(e) => setWtWsId(e.target.value)}
                  style={{ minWidth: 180 }}
                >
                  {workspaces.map((w) => (
                    <option key={w.id} value={w.id}>
                      {w.name}
                    </option>
                  ))}
                </Select>
                <Input
                  value={mergeTargetBranch}
                  onChange={(e) => setMergeTargetBranch(e.target.value)}
                  placeholder="合入目标分支 (main)"
                  style={{ width: 130 }}
                />
                <Button
                  variant="ghost"
                  size="xs"
                  disabled={loadingWt || !wtWsId}
                  onClick={() => void loadWorktrees(wtWsId)}
                >
                  <RefreshCw size={12} className={loadingWt ? "zf-spin" : ""} /> 扫描
                </Button>
              </div>
            }
          />
          <PanelBody style={{ gap: 10 }}>
            {worktrees.length === 0 ? (
              <EmptyState
                icon={<GitBranch size={20} />}
                title="未检测到 Git Worktree"
                description="请确认当前项目已初始化 Git 仓库；当工作流开启 `worktree: isolated` 并行裂化任务时，所有隔离工作区都会在此集中纳管。"
              />
            ) : (
              worktrees.map((wt) => (
                <Card key={wt.path} variant="subtle" padding="sm" className="zf-ops-wt-card">
                  <div className="zf-ops-health-head">
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                      <Badge variant={wt.is_main ? "accent" : wt.is_zeroflow ? "dynamic" : "neutral"}>
                        {wt.is_main ? "主工作区" : wt.is_zeroflow ? "ZeroFlow 隔离区" : "外部 Worktree"}
                      </Badge>
                      <strong className="zf-mono">{wt.branch || "(detached)"}</strong>
                      <code className="zf-inline-code">{wt.head_oid}</code>
                      {wt.ahead_commits > 0 && (
                        <Badge variant="ok" mono>
                          +{wt.ahead_commits} commits
                        </Badge>
                      )}
                      {wt.dirty_files_count > 0 && (
                        <Badge variant="warn" mono>
                          {wt.dirty_files_count} 处未提交改动
                        </Badge>
                      )}
                      {wt.has_conflict && (
                        <Badge variant="err">
                          <AlertTriangle size={10} /> 存在冲突
                        </Badge>
                      )}
                    </div>

                    {!wt.is_main && (
                      <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                        {wt.flow_id && (
                          <Button
                            variant="ghost"
                            size="xs"
                            onClick={() => onJumpToFlowNode(wt.workspace_id, wt.flow_id!)}
                          >
                            <ArrowUpRight size={11} /> 查看 Flow
                          </Button>
                        )}
                        <Button
                          variant="primary"
                          size="xs"
                          disabled={busyWtPath === wt.path}
                          onClick={() => void handleMergeWorktree(wt)}
                        >
                          <GitMerge size={11} /> 合入 {mergeTargetBranch || "main"}
                        </Button>
                        <Button
                          variant="danger"
                          size="xs"
                          disabled={busyWtPath === wt.path}
                          onClick={() => void handleRemoveWorktree(wt, wt.dirty_files_count > 0)}
                        >
                          <Trash2 size={11} /> {wt.dirty_files_count > 0 ? "强制清理" : "释放"}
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
          </PanelBody>
        </Panel>
      )}

      {/* Tab 3: 工程度量与成本看板 */}
      {section === "metrics" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 12, flex: 1, minHeight: 0, overflowY: "auto" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
            <Select
              value={metricsFlowId}
              onChange={(e) => setMetricsFlowId(e.target.value)}
              style={{ maxWidth: 340 }}
            >
              <option value="all">全局跨项目聚合度量</option>
              {flowOverviews.map((o) => (
                <option key={o.flow.flow_id} value={o.flow.flow_id}>
                  {o.workspace_name} · {o.flow.workflow_name} ({o.flow.flow_id})
                </option>
              ))}
            </Select>
            <Button
              variant="ghost"
              size="xs"
              disabled={loadingMetrics}
              onClick={() => void loadMetrics(metricsFlowId)}
            >
              <RefreshCw size={12} className={loadingMetrics ? "zf-spin" : ""} /> 刷新指标
            </Button>
          </div>

          {metrics && (
            <>
              <div className="zf-telemetry-strip">
                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">一次通过率 (FPY)</span>
                  <strong className="zf-tower-kpi-val zf-tabular" style={{ color: "var(--zf-ok-fg)" }}>
                    {metrics.first_pass_rate.toFixed(1)}%
                  </strong>
                  <span className="zf-tower-kpi-sub zf-tabular">
                    共 {metrics.total_runs} 次节点执行 · 失败 {metrics.failed_runs}
                  </span>
                </div>

                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">平均节点耗时</span>
                  <strong className="zf-tower-kpi-val zf-tabular">
                    {formatDurationMs(metrics.avg_node_duration_ms)}
                  </strong>
                  <span className="zf-tower-kpi-sub zf-tabular">
                    累计执行 {formatDurationMs(metrics.total_duration_ms)}
                  </span>
                </div>

                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">容错重试 / 返工</span>
                  <strong className="zf-tower-kpi-val zf-tabular">
                    {metrics.total_retries} / {metrics.total_reworks}
                  </strong>
                  <span className="zf-tower-kpi-sub zf-tabular">
                    自动重试 {metrics.total_retries} · 模型降级 {metrics.total_fallbacks}
                  </span>
                </div>

                <div className="zf-telemetry-cell">
                  <span className="zf-tower-kpi-label">估算 Token 与成本</span>
                  <strong className="zf-tower-kpi-val zf-tabular">
                    ${metrics.total_estimated_cost_usd.toFixed(3)}
                  </strong>
                  <span className="zf-tower-kpi-sub zf-tabular">
                    In {formatTokens(metrics.total_input_tokens)} · Out {formatTokens(metrics.total_output_tokens)}
                  </span>
                </div>
              </div>

              <div className="zf-ops-metrics-grid">
                <Panel>
                  <PanelHeader title="按 Runtime / 模型执行分布" icon={<BarChart3 size={14} />} />
                  <PanelBody style={{ gap: 12 }}>
                    {metrics.by_runtime.length === 0 ? (
                      <div className="zf-text-xs zf-text-muted">暂无节点执行遥测记录</div>
                    ) : (
                      metrics.by_runtime.map((b, idx) => {
                        const pct = Math.max(8, Math.round((b.runs / maxRuntimeRuns) * 100));
                        const isLead = idx === 0 || b.runs === maxRuntimeRuns;
                        return (
                          <div key={`${b.runtime_id}:${b.model_id}`} className="zf-ops-dist-row">
                            <div className="zf-ops-dist-head">
                              <span className="zf-mono zf-text-xs">
                                {b.runtime_id} · <strong>{b.model_id}</strong>
                              </span>
                              <span className="zf-mono zf-text-2xs zf-text-muted zf-tabular">
                                {b.runs} 次 · {formatTokens(b.total_tokens)} tok · ${b.estimated_cost_usd.toFixed(3)}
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
                  <PanelHeader title="节点耗时瓶颈排行" icon={<Clock size={14} />} />
                  <PanelBody style={{ gap: 6 }}>
                    {metrics.by_node.length === 0 ? (
                      <div className="zf-text-xs zf-text-muted">暂无节点瓶颈数据</div>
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

      {/* Tab 4: 外部异步告警通道 */}
      {section === "notifications" && (
        <div className="zf-config-split">
          <Panel>
            <PanelHeader
              title="外部异步告警通道"
              icon={<Bell size={14} />}
              actions={
                <Button variant="primary" size="xs" onClick={() => selectChannelForEdit(null)}>
                  <Plus size={12} /> 新建通道
                </Button>
              }
            />
            <PanelBody style={{ gap: 8 }}>
              {channels.length === 0 ? (
                <EmptyState
                  icon={<Bell size={18} />}
                  title="尚未配置外部告警通道"
                  description="支持接入飞书、钉钉、企业微信、Slack 与自定义 Webhook。无人值守过夜运行时，审批阻塞或异常失败会秒级推送到手机。"
                />
              ) : (
                channels.map((ch) => (
                  <Card
                    key={ch.id}
                    variant="interactive"
                    padding="sm"
                    selected={selectedChId === ch.id}
                    onClick={() => selectChannelForEdit(ch)}
                    style={{ display: "flex", flexDirection: "column", gap: 6 }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                      <strong className="zf-text-sm">{ch.name}</strong>
                      <Badge variant={ch.enabled ? "ok" : "neutral"} dot>
                        {ch.enabled ? "已启用" : "已停用"}
                      </Badge>
                    </div>
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      <Badge variant="accent" mono>
                        {ch.kind}
                      </Badge>
                      <span className="zf-text-2xs zf-text-muted">
                        {ch.events.length > 0 ? `${ch.events.length} 类订阅事件` : "全部事件"}
                      </span>
                    </div>
                  </Card>
                ))
              )}
            </PanelBody>
          </Panel>

          <Panel>
            <PanelHeader
              title={selectedChId ? "编辑外部告警通道" : "新建外部告警通道"}
              icon={<Send size={14} />}
              actions={
                selectedChId ? (
                  <div style={{ display: "inline-flex", gap: 6 }}>
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={testingChId === selectedChId}
                      onClick={() => void handleTestChannel(selectedChId)}
                    >
                      <Send size={11} /> {testingChId === selectedChId ? "发送中..." : "发送测试推送"}
                    </Button>
                    <Button
                      variant="danger"
                      size="xs"
                      onClick={async () => {
                        await api.deleteNotificationChannel(selectedChId);
                        await loadChannels();
                        selectChannelForEdit(null);
                        toast.info("已删除告警通道");
                      }}
                    >
                      <Trash2 size={11} /> 删除
                    </Button>
                  </div>
                ) : undefined
              }
            />
            <PanelBody style={{ gap: 12 }}>
              <div className="zf-form-grid-2">
                <Field label="通道名称">
                  <Input
                    value={chName}
                    onChange={(e) => setChName(e.target.value)}
                    placeholder="例如：研发值守飞书群"
                  />
                </Field>
                <Field label="平台协议">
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

              <Field
                label="签名密钥 Secret（可选）"
                hint="飞书自动计算 timestamp+sign；通用 Webhook 自动附加 X-ZeroFlow-Signature: sha256=..."
              >
                <Input
                  type="password"
                  value={chSecret}
                  onChange={(e) => setChSecret(e.target.value)}
                  placeholder="留空表示不启用 HMAC 签名"
                />
              </Field>

              <Field label="触发推送的事件类型">
                <div className="zf-studio-toggle-chips">
                  {NOTIF_EVENT_OPTIONS.map((ev) => {
                    const active = chEvents.includes(ev.id);
                    return (
                      <button
                        key={ev.id}
                        type="button"
                        className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                        onClick={() =>
                          setChEvents((prev) =>
                            active ? prev.filter((x) => x !== ev.id) : [...prev, ev.id]
                          )
                        }
                      >
                        {ev.label}
                      </button>
                    );
                  })}
                </div>
              </Field>

              <label className="zf-studio-check-label">
                <input
                  type="checkbox"
                  checked={chEnabled}
                  onChange={(e) => setChEnabled(e.target.checked)}
                />
                <span>启用该外部告警通道（命中订阅事件时后台异步推送）</span>
              </label>

              <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                <Button variant="primary" disabled={savingCh} onClick={() => void handleSaveChannel()}>
                  <Save size={13} /> {savingCh ? "保存中..." : "保存通道配置"}
                </Button>
              </div>
            </PanelBody>
          </Panel>
        </div>
      )}
    </div>
  );
}
