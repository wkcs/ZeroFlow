import { useMemo, useState } from "react";
import { Activity, BarChart3 } from "lucide-react";
import { useI18n } from "../../i18n";
import type {
  FlowMetricsSummary,
  FlowOverview,
  UsageHeroSummary,
} from "../../types";
import { Select } from "../ui";
import {
  formatCompactTokens,
  formatDurationMs,
  formatExactNumber,
  formatUsd,
} from "./usageFormat";

export interface UsageHeroCardsProps {
  hero: UsageHeroSummary | null;
  metrics: FlowMetricsSummary | null;
  flowOverviews: FlowOverview[];
  metricsFlowId: string;
  onChangeMetricsFlowId: (flowId: string) => void;
}

/** 将 YYYY-MM-DD 格式化为中文短日期（如 "1月12日"） */
function formatIsoDayShort(dateKey: string): string {
  const parts = dateKey.split("-");
  if (parts.length !== 3) return dateKey;
  const month = Number(parts[1]);
  const day = Number(parts[2]);
  if (!Number.isFinite(month) || !Number.isFinite(day)) return dateKey;
  return `${month}月${day}日`;
}

/**
 * 用量页顶部双摘要卡（2 列等宽）：
 * - 左卡「用量统计」：今日 Token 大数 + 近 30 天聚合摘要 + 右侧 30 天细柱微图（今日强调色标识）；
 * - 右卡「工作流效率」：全部项目/单工作流安静切换 + 一次通过率大数 + 环形达成率 SVG + 最慢 3 个节点摘要。
 */
export function UsageHeroCards({
  hero,
  metrics,
  flowOverviews,
  metricsFlowId,
  onChangeMetricsFlowId,
}: UsageHeroCardsProps) {
  const { t } = useI18n();
  const [hoveredDayIdx, setHoveredDayIdx] = useState<number | null>(null);

  const daily30d = hero?.daily_30d ?? [];
  const maxDayTokens = useMemo(
    () => Math.max(1, ...daily30d.map((d) => d.tokens)),
    [daily30d]
  );

  // 按平均节点耗时降序提取最多 3 个最慢节点
  const slowestNodes = useMemo(() => {
    const list = metrics?.by_node ?? [];
    return [...list]
      .sort((a, b) => b.avg_duration_ms - a.avg_duration_ms)
      .slice(0, 3);
  }, [metrics]);

  const flowSelectOptions = useMemo(
    () => [
      { value: "all", label: "全部项目聚合" },
      ...flowOverviews.map((o) => ({
        value: o.flow.flow_id,
        label: `${o.workspace_name} · ${o.flow.session_title || o.flow.workflow_name}`,
      })),
    ],
    [flowOverviews]
  );

  const hoveredDay =
    hoveredDayIdx !== null && hoveredDayIdx >= 0 && hoveredDayIdx < daily30d.length
      ? daily30d[hoveredDayIdx]
      : null;

  // 工作流一次通过率环形进度参数（半径 20，周长约 125.66）
  const hasRuns = Boolean(metrics && metrics.total_runs > 0);
  const passRate = hasRuns ? Math.max(0, Math.min(100, metrics!.first_pass_rate)) : 0;
  const ringRadius = 20;
  const ringCirc = 2 * Math.PI * ringRadius;
  const ringDashOffset = ringCirc * (1 - passRate / 100);
  const ringStroke = !hasRuns
    ? "var(--zf-chart-bar-muted)"
    : passRate >= 85
      ? "var(--zf-ok)"
      : passRate >= 65
        ? "var(--zf-warn)"
        : "var(--zf-err)";

  return (
    <div className="zf-usage-hero-grid">
      {/* 左卡：用量统计（今日 + 近 30 天趋势微柱） */}
      <section className="zf-usage-card zf-usage-hero-card" aria-label="用量统计概览">
        <div className="zf-usage-hero-head">
          <div className="zf-usage-card-title">
            <BarChart3 size={14} strokeWidth={1.5} className="zf-usage-card-icon" />
            <span>{t("ops.usage.summary")}</span>
          </div>
          <span className="zf-usage-hero-hint zf-tabular">
            {hoveredDay
              ? `${formatIsoDayShort(hoveredDay.date)}${hoveredDay.is_today ? "（今日）" : ""} · ${formatCompactTokens(
                  hoveredDay.tokens
                )} · ${formatUsd(hoveredDay.cost_usd, true)}`
              : "近 30 天趋势"}
          </span>
        </div>

        <div className="zf-usage-hero-body">
          <div className="zf-usage-hero-primary">
            <div className="zf-usage-hero-metric-line">
              <strong
                className="zf-usage-hero-figure zf-tabular"
                title={
                  hero
                    ? `今日精确用量：${formatExactNumber(hero.today_tokens)} token · 估算费用 ${formatUsd(
                        hero.today_cost_usd
                      )}`
                    : undefined
                }
              >
                {hero ? formatCompactTokens(hero.today_tokens) : "—"}
              </strong>
              <span className="zf-usage-hero-unit">{t("ops.usage.todayTokens")}</span>
            </div>
            <div className="zf-usage-hero-sub zf-tabular">
              {hero ? (
                <>
                  近 30 天 {formatCompactTokens(hero.last_30d_tokens)} · 约{" "}
                  {formatUsd(hero.last_30d_cost_usd, true)}
                </>
              ) : (
                "正在读取用量统计…"
              )}
            </div>
          </div>

          <div
            className="zf-usage-hero-spark"
            aria-label="近 30 天每日 Token 趋势微图"
            onMouseLeave={() => setHoveredDayIdx(null)}
          >
            <svg
              className="zf-usage-hero-spark-svg"
              viewBox="0 0 180 54"
              preserveAspectRatio="none"
              role="img"
              aria-label="近 30 天每日用量柱状微图"
            >
              {daily30d.map((day, idx) => {
                const slotW = 180 / Math.max(1, daily30d.length);
                const barW = Math.max(2, slotW - 2);
                const x = idx * slotW + (slotW - barW) / 2;
                const ratio = day.tokens > 0 ? day.tokens / maxDayTokens : 0;
                const barH = day.tokens > 0 ? Math.max(4, Math.round(ratio * 46)) : 2;
                const y = 52 - barH;
                const isHovered = hoveredDayIdx === idx;
                const fill = day.is_today
                  ? "var(--zf-accent)"
                  : isHovered
                    ? "var(--zf-chart-series-1)"
                    : "var(--zf-chart-bar-muted)";

                return (
                  <g
                    key={day.date}
                    className="zf-usage-hero-spark-col"
                    onMouseEnter={() => setHoveredDayIdx(idx)}
                  >
                    {/* 透明全高命中区，方便细柱悬停交互 */}
                    <rect
                      x={idx * slotW}
                      y={0}
                      width={slotW}
                      height={54}
                      fill="transparent"
                    />
                    <rect
                      x={x}
                      y={y}
                      width={barW}
                      height={barH}
                      rx={1.5}
                      fill={fill}
                    />
                  </g>
                );
              })}
            </svg>
          </div>
        </div>
      </section>

      {/* 右卡：工作流效率（一次通过率 + 环形图 + 最慢 3 节点） */}
      <section className="zf-usage-card zf-usage-hero-card" aria-label="工作流效率概览">
        <div className="zf-usage-hero-head">
          <div className="zf-usage-card-title">
            <Activity size={14} strokeWidth={1.5} className="zf-usage-card-icon" />
            <span>{t("ops.usage.efficiency")}</span>
          </div>
          <Select
            size="sm"
            variant="quiet"
            align="end"
            value={metricsFlowId}
            aria-label="筛选工作流效率范围"
            options={flowSelectOptions}
            onValueChange={onChangeMetricsFlowId}
            className="zf-usage-hero-select"
          />
        </div>

        <div className="zf-usage-hero-body zf-usage-hero-efficiency">
          <div className="zf-usage-hero-primary">
            <div className="zf-usage-hero-metric-line">
              <strong
                className="zf-usage-hero-figure zf-tabular"
                title={
                  hasRuns && metrics
                    ? `完成 ${metrics.completed_runs} / 总计 ${metrics.total_runs}（失败 ${metrics.failed_runs}）`
                    : undefined
                }
              >
                {hasRuns ? `${passRate.toFixed(1)}%` : "—"}
              </strong>
              <span className="zf-usage-hero-unit">{t("ops.usage.firstPassRate")}</span>
            </div>
            <div className="zf-usage-hero-sub zf-tabular">
              {hasRuns && metrics ? (
                <>
                  {formatExactNumber(metrics.total_runs)} 次执行 · 均耗{" "}
                  {formatDurationMs(metrics.avg_node_duration_ms)} · 重试/返工{" "}
                  {metrics.total_retries}/{metrics.total_reworks}
                </>
              ) : (
                "暂无工作流节点执行记录"
              )}
            </div>
          </div>

          <div className="zf-usage-hero-eff-right">
            <svg
              className="zf-usage-eff-ring"
              width={48}
              height={48}
              viewBox="0 0 48 48"
              role="img"
              aria-label={hasRuns ? `一次通过率 ${passRate.toFixed(1)}%` : "暂无执行数据"}
            >
              <circle
                cx={24}
                cy={24}
                r={ringRadius}
                fill="none"
                stroke="var(--zf-chart-grid)"
                strokeWidth={4.5}
              />
              <circle
                cx={24}
                cy={24}
                r={ringRadius}
                fill="none"
                stroke={ringStroke}
                strokeWidth={4.5}
                strokeLinecap="round"
                strokeDasharray={ringCirc}
                strokeDashoffset={ringDashOffset}
                transform="rotate(-90 24 24)"
                className="zf-usage-eff-ring-arc"
              />
            </svg>

            <div className="zf-usage-slow-nodes" aria-label="最慢节点摘要">
              {slowestNodes.length === 0 ? (
                <span className="zf-usage-slow-empty">暂无耗时排行</span>
              ) : (
                slowestNodes.map((node) => (
                  <div
                    key={node.node_key}
                    className="zf-usage-slow-row"
                    title={`${node.node_key} · 均耗 ${formatDurationMs(
                      node.avg_duration_ms
                    )} · ${node.runs} 次${
                      node.total_retries > 0 ? ` · 重试 ${node.total_retries}` : ""
                    }${node.failures > 0 ? ` · 失败 ${node.failures}` : ""}`}
                  >
                    <span className="zf-usage-slow-key zf-mono">{node.node_key}</span>
                    <span className="zf-usage-slow-dur zf-tabular">
                      {formatDurationMs(node.avg_duration_ms)}
                    </span>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      </section>
    </div>
  );
}
