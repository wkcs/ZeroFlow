import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { BarChart3, RefreshCw, Settings } from "lucide-react";
import { api, subscribeTauriEvent } from "../../api";
import type {
  ExportFormat,
  FlowMetricsSummary,
  FlowOverview,
  RuntimeView,
  UsageBreakdownItem,
  UsageKind,
  UsageRangePreset,
  UsageScope,
  UsageStatusPayload,
  UsageSummaryPayload,
  UsageSummaryQuery,
} from "../../types";
import { Button, Card, EmptyState, toast } from "../ui";
import { UsageActivityHeatmap } from "./UsageActivityHeatmap";
import {
  UsageBreakdownCard,
  type BreakdownDimension,
} from "./UsageBreakdownCard";
import { UsageHeroCards } from "./UsageHeroCards";
import { UsageHourlyChart } from "./UsageHourlyChart";
import { UsageKpiGrid } from "./UsageKpiGrid";
import {
  UsageToolbar,
  type UsageCustomDateRange,
  type UsageDrilldownFilter,
} from "./UsageToolbar";
import { UsageTrendChart } from "./UsageTrendChart";
import {
  OTHER_SERIES_COLOR_VAR,
  downloadTextFile,
  formatDateRangeText,
  getSeriesColorVar,
} from "./usageFormat";

export interface UsageDashboardPaneProps {
  flowOverviews: FlowOverview[];
  runtimeConfigs: RuntimeView[];
  onOpenUsageSettings?: () => void;
}

/**
 * 「运维与度量 → 用量」主视图容器：
 * - 管理时间范围、自定义区间、运行时筛选、数据源与四维下钻条件；
 * - 并发加载 `getUsageSummary`、`getUsageStatus` 与工作流效率 `getMetricsSummary`；
 * - 订阅 `zeroflow://usage-updated` 并在 400ms 防抖后静默刷新；
 * - 统一协调多图表的运行时稳定色板、全页下钻过滤与 CSV / JSON 导出。
 */
export function UsageDashboardPane({
  flowOverviews,
  runtimeConfigs,
  onOpenUsageSettings,
}: UsageDashboardPaneProps) {
  const [rangePreset, setRangePreset] = useState<UsageRangePreset>("30d");
  const [customRange, setCustomRange] = useState<UsageCustomDateRange | null>(null);
  const [scope, setScope] = useState<UsageScope>("all");
  const [runtimeFilter, setRuntimeFilter] = useState<string | null>(null);
  const [drilldown, setDrilldown] = useState<UsageDrilldownFilter>({
    model: null,
    projectPath: null,
    kind: null,
  });

  const [metricsFlowId, setMetricsFlowId] = useState<string>("all");
  const [metrics, setMetrics] = useState<FlowMetricsSummary | null>(null);

  const [summary, setSummary] = useState<UsageSummaryPayload | null>(null);
  const [usageStatus, setUsageStatus] = useState<UsageStatusPayload | null>(null);
  const [loading, setLoading] = useState(true);
  const [refreshing, setRefreshing] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [triggeringScan, setTriggeringScan] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);

  // 记录已知运行时顺序，保证下钻过滤后下拉列表选项和色板保持稳定
  const [knownRuntimes, setKnownRuntimes] = useState<string[]>([]);
  const summarySeqRef = useRef(0);

  const activeQuery = useMemo<UsageSummaryQuery>(
    () => ({
      range_preset: rangePreset,
      from_ms: rangePreset === "custom" ? customRange?.fromMs ?? null : null,
      to_ms: rangePreset === "custom" ? customRange?.toMs ?? null : null,
      // 遵循后端约定：东八区为 +480
      tz_offset_minutes: -new Date().getTimezoneOffset(),
      scope,
      runtime_id: runtimeFilter,
      model: drilldown.model,
      project_path: drilldown.projectPath,
      kind: drilldown.kind,
    }),
    [rangePreset, customRange, scope, runtimeFilter, drilldown]
  );

  const loadSummaryAndStatus = useCallback(
    async (query: UsageSummaryQuery, silent = false) => {
      const seq = ++summarySeqRef.current;
      if (!silent) {
        setRefreshing(true);
        setLoadError(null);
      }
      try {
        const [nextSummary, nextStatus] = await Promise.all([
          api.getUsageSummary(query),
          api.getUsageStatus().catch(() => null),
        ]);
        if (seq !== summarySeqRef.current) return;
        setSummary(nextSummary);
        if (nextStatus) setUsageStatus(nextStatus);
        setLoadError(null);

        // 维护稳定有序的运行时列表（全量无运行时过滤时按最新总量排序）
        setKnownRuntimes((prev) => {
          const fromSummary = nextSummary.by_runtime_totals.map((r) => r.runtime_id);
          const fromStatus = (nextStatus?.sources ?? [])
            .filter((s) => s.imported_requests > 0 || s.status === "discovered")
            .map((s) => s.runtime_id);
          if (!query.runtime_id && !query.model && !query.project_path && !query.kind) {
            const ordered = new Set<string>([...fromSummary, ...fromStatus]);
            return Array.from(ordered);
          }
          const merged = new Set<string>([...prev, ...fromSummary, ...fromStatus]);
          return Array.from(merged);
        });
      } catch (e) {
        if (seq !== summarySeqRef.current) return;
        const msg = String(e);
        setLoadError(msg);
        if (!silent) toast.err(`加载用量数据失败：${msg}`);
      } finally {
        if (seq === summarySeqRef.current) {
          setLoading(false);
          setRefreshing(false);
        }
      }
    },
    []
  );

  const loadMetrics = useCallback(async (fid: string) => {
    try {
      const res = await api.getMetricsSummary(fid === "all" ? null : fid);
      setMetrics(res);
    } catch {
      // 工作流效率摘要读取失败时静默保持上一份数据，避免干扰主用量面板
    }
  }, []);

  // 查询条件变化时重新拉取用量数据
  useEffect(() => {
    void loadSummaryAndStatus(activeQuery, false);
  }, [activeQuery, loadSummaryAndStatus]);

  // 工作流效率下拉切换独立拉取，不重绘整页用量图表
  useEffect(() => {
    void loadMetrics(metricsFlowId);
  }, [metricsFlowId, loadMetrics]);

  // 订阅后端增量扫描与自身记账广播事件，400ms 防抖静默刷新
  const activeQueryRef = useRef(activeQuery);
  activeQueryRef.current = activeQuery;
  const metricsFlowIdRef = useRef(metricsFlowId);
  metricsFlowIdRef.current = metricsFlowId;

  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let debounceTimer: number | null = null;

    void subscribeTauriEvent("zeroflow://usage-updated", () => {
      if (debounceTimer !== null) window.clearTimeout(debounceTimer);
      debounceTimer = window.setTimeout(() => {
        debounceTimer = null;
        void loadSummaryAndStatus(activeQueryRef.current, true);
        void loadMetrics(metricsFlowIdRef.current);
      }, 400);
    }).then((fn) => {
      unlisten = fn;
    });

    return () => {
      if (debounceTimer !== null) window.clearTimeout(debounceTimer);
      unlisten?.();
    };
  }, [loadSummaryAndStatus, loadMetrics]);

  // 跨图表一致的运行时稳定色板（按总量序分配 series-1..8，超出归 other）
  const runtimeColorMap = useMemo(() => {
    const map = new Map<string, string>();
    const seedOrder =
      knownRuntimes.length > 0
        ? knownRuntimes
        : (summary?.by_runtime_totals ?? []).map((r) => r.runtime_id);
    seedOrder.forEach((rtId, idx) => {
      map.set(rtId, idx < 8 ? getSeriesColorVar(idx) : OTHER_SERIES_COLOR_VAR);
    });
    for (const rt of summary?.by_runtime_totals ?? []) {
      if (!map.has(rt.runtime_id)) {
        const idx = map.size;
        map.set(
          rt.runtime_id,
          idx < 8 ? getSeriesColorVar(idx) : OTHER_SERIES_COLOR_VAR
        );
      }
    }
    return map;
  }, [knownRuntimes, summary]);

  const handleChangeRange = (
    preset: UsageRangePreset,
    custom?: UsageCustomDateRange | null
  ) => {
    setRangePreset(preset);
    setCustomRange(preset === "custom" ? custom ?? null : null);
  };

  const handleDrilldown = (
    dimension: BreakdownDimension,
    item: UsageBreakdownItem
  ) => {
    if (dimension === "runtimes") {
      setRuntimeFilter((prev) => (prev === item.id ? null : item.id));
      return;
    }
    if (dimension === "models") {
      setDrilldown((prev) => ({
        ...prev,
        model: prev.model === item.id ? null : item.id,
      }));
      return;
    }
    if (dimension === "projects") {
      if (!item.id) return;
      setDrilldown((prev) => ({
        ...prev,
        projectPath: prev.projectPath === item.id ? null : item.id,
      }));
      return;
    }
    const kindVal = item.id as UsageKind;
    setDrilldown((prev) => ({
      ...prev,
      kind: prev.kind === kindVal ? null : kindVal,
    }));
  };

  const handleRemoveDrilldownKey = (
    key: "runtime" | "model" | "project" | "kind"
  ) => {
    if (key === "runtime") {
      setRuntimeFilter(null);
      return;
    }
    setDrilldown((prev) => ({
      ...prev,
      model: key === "model" ? null : prev.model,
      projectPath: key === "project" ? null : prev.projectPath,
      kind: key === "kind" ? null : prev.kind,
    }));
  };

  const handleClearAllDrilldowns = () => {
    setRuntimeFilter(null);
    setDrilldown({ model: null, projectPath: null, kind: null });
  };

  const handleRefresh = () => {
    void loadSummaryAndStatus(activeQuery, false);
    void loadMetrics(metricsFlowId);
  };

  const handleScanNowFromEmpty = async () => {
    setTriggeringScan(true);
    try {
      const nextStatus = await api.triggerUsageScan(null, false);
      setUsageStatus(nextStatus);
      await loadSummaryAndStatus(activeQuery, false);
      toast.ok("已完成本机 CLI 日志增量扫描");
    } catch (e) {
      toast.err(`触发日志扫描失败：${String(e)}`);
    } finally {
      setTriggeringScan(false);
    }
  };

  const handleExport = async (format: ExportFormat) => {
    setExporting(true);
    try {
      const content = await api.exportUsageData(format, activeQuery);
      const now = new Date();
      const pad = (n: number) => (n < 10 ? `0${n}` : String(n));
      const stamp = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(
        now.getDate()
      )}`;
      const filename = `zeroflow-usage-${rangePreset}-${stamp}.${format}`;
      const mime =
        format === "csv"
          ? "text/csv;charset=utf-8"
          : "application/json;charset=utf-8";
      downloadTextFile(filename, content, mime);
      toast.ok(`已导出 ${filename}`);
    } catch (e) {
      toast.err(`导出用量数据失败：${String(e)}`);
    } finally {
      setExporting(false);
    }
  };

  const hasAnyFilter = Boolean(
    runtimeFilter || drilldown.model || drilldown.projectPath || drilldown.kind
  );

  const rangeText = summary
    ? formatDateRangeText(summary.range.from_ms, summary.range.to_ms)
    : "—";

  const isGlobalEmpty = Boolean(
    summary &&
      !hasAnyFilter &&
      summary.totals.total_tokens === 0 &&
      summary.totals.requests === 0 &&
      summary.hero.last_30d_tokens === 0
  );

  return (
    <div className="zf-usage-dashboard">
      {/* 1. 顶部双摘要卡：左「用量统计」 / 右「工作流效率」 */}
      <UsageHeroCards
        hero={summary?.hero ?? null}
        metrics={metrics}
        flowOverviews={flowOverviews}
        metricsFlowId={metricsFlowId}
        onChangeMetricsFlowId={setMetricsFlowId}
      />

      {/* 2. 吸顶筛选工具条 */}
      <UsageToolbar
        rangePreset={rangePreset}
        customRange={customRange}
        onChangeRange={handleChangeRange}
        runtimeFilter={runtimeFilter}
        onChangeRuntimeFilter={setRuntimeFilter}
        availableRuntimes={knownRuntimes}
        runtimeConfigs={runtimeConfigs}
        scope={scope}
        onChangeScope={setScope}
        rangeText={rangeText}
        scanning={Boolean(usageStatus?.scanning)}
        refreshing={refreshing}
        exporting={exporting}
        onRefresh={handleRefresh}
        onExport={(fmt) => void handleExport(fmt)}
        onOpenUsageSettings={onOpenUsageSettings}
        activeDrilldown={drilldown}
        onRemoveDrilldownKey={handleRemoveDrilldownKey}
        onClearAllDrilldowns={handleClearAllDrilldowns}
      />

      {/* 3. 主体区：加载态 / 错误态 / 全空引导 / 全套可视化图表 */}
      {loading && !summary ? (
        <Card variant="well" padding="lg" className="zf-usage-empty-card">
          <div className="zf-usage-loading-text">正在汇总算力用量数据…</div>
        </Card>
      ) : loadError && !summary ? (
        <Card variant="well" padding="lg" className="zf-usage-empty-card">
          <EmptyState
            icon={<BarChart3 size={20} strokeWidth={1.5} />}
            title="用量数据加载失败"
            description={loadError}
            action={
              <Button variant="secondary" size="sm" onClick={handleRefresh}>
                <RefreshCw size={13} strokeWidth={1.5} /> 重试
              </Button>
            }
          />
        </Card>
      ) : isGlobalEmpty ? (
        <Card variant="well" padding="lg" className="zf-usage-empty-card">
          <EmptyState
            icon={<BarChart3 size={20} strokeWidth={1.5} />}
            title="暂无算力用量记录"
            description="在 ZeroFlow 中发起对话或工作流执行后会自动记账；也可开启本机 CLI 日志扫描以汇总过往用量。"
            action={
              <div className="zf-usage-empty-actions">
                <Button
                  variant="primary"
                  size="sm"
                  disabled={triggeringScan}
                  onClick={() => void handleScanNowFromEmpty()}
                >
                  <RefreshCw
                    size={13}
                    strokeWidth={1.5}
                    className={triggeringScan ? "zf-spin" : ""}
                  />
                  <span>立即增量扫描</span>
                </Button>
                {onOpenUsageSettings && (
                  <Button
                    variant="secondary"
                    size="sm"
                    onClick={onOpenUsageSettings}
                  >
                    <Settings size={13} strokeWidth={1.5} />
                    <span>配置日志源</span>
                  </Button>
                )}
              </div>
            }
          />
        </Card>
      ) : summary ? (
        <>
          {/* 四联 KPI 卡片 */}
          <UsageKpiGrid summary={summary} />

          {/* 核心双栏：左周期堆叠柱图 + 右四维环形明细 */}
          <div className="zf-usage-main-grid">
            <UsageTrendChart
              series={summary.series}
              byRuntimeTotals={summary.by_runtime_totals}
              runtimeColorMap={runtimeColorMap}
              runtimeConfigs={runtimeConfigs}
            />

            <UsageBreakdownCard
              breakdowns={summary.breakdowns}
              runtimeColorMap={runtimeColorMap}
              runtimeConfigs={runtimeConfigs}
              activeRuntimeFilter={runtimeFilter}
              activeModelFilter={drilldown.model}
              activeProjectFilter={drilldown.projectPath}
              activeKindFilter={drilldown.kind}
              onDrilldown={handleDrilldown}
            />
          </div>

          {/* 底部双栏：左近 12 个月活动热力图 + 右 24 小时节律分布 */}
          <div className="zf-usage-bottom-grid">
            <UsageActivityHeatmap days={summary.activity_12m} />
            <UsageHourlyChart hourly={summary.hourly} />
          </div>
        </>
      ) : null}
    </div>
  );
}
