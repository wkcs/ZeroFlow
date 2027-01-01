import { useMemo } from "react";
import { useI18n } from "../../i18n";
import type { UsageSummaryPayload } from "../../types";
import {
  formatCompactTokens,
  formatExactNumber,
  formatPercent,
  formatSingleDayCn,
  formatUsd,
} from "./usageFormat";

export interface UsageKpiGridProps {
  summary: UsageSummaryPayload;
}

interface MiniSparkProps {
  values: number[];
  ariaLabel: string;
  accentVar?: string;
}

/** 轻量无噪点趋势微柱图，用于前三张 KPI 卡片右侧底部 */
function KpiMiniSpark({
  values,
  ariaLabel,
  accentVar = "var(--zf-chart-series-1)",
}: MiniSparkProps) {
  const maxVal = Math.max(1, ...values);
  const bars = values.length > 0 ? values : [0, 0, 0, 0, 0, 0];
  const width = 84;
  const height = 28;
  const slotW = width / bars.length;
  const barW = Math.max(2, slotW - 1.5);

  return (
    <svg
      className="zf-usage-kpi-spark"
      width={width}
      height={height}
      viewBox={`0 0 ${width} ${height}`}
      role="img"
      aria-label={ariaLabel}
    >
      {bars.map((v, idx) => {
        const ratio = v > 0 ? v / maxVal : 0;
        const h = v > 0 ? Math.max(3, Math.round(ratio * (height - 4))) : 1.5;
        const x = idx * slotW + (slotW - barW) / 2;
        const y = height - h;
        const isLast = idx === bars.length - 1 && v > 0;
        return (
          <rect
            key={idx}
            x={x}
            y={y}
            width={barW}
            height={h}
            rx={1}
            fill={isLast ? accentVar : "var(--zf-chart-bar-muted)"}
          />
        );
      })}
    </svg>
  );
}

/**
 * 四联 KPI 卡片（等宽 4 列）：
 * 1. Token（起始日期 + 总量 + 微柱 + 日均与活跃天数比）
 * 2. 请求数（起始日期 + 总量 + 微柱 + 日均与单次均 Token）
 * 3. 估算费用（价目日期 + 金额 + 微柱 + 单次费用与未定价提示）
 * 4. 来自缓存（语义绿节省金额 + 占比 + 四色图例与四色分段条 + 读写汇总）
 */
export function UsageKpiGrid({ summary }: UsageKpiGridProps) {
  const { t } = useI18n();
  const { totals, range, spark } = summary;

  const sinceLabel = useMemo(() => {
    if (range.preset === "today") return "今日统计";
    const effectiveStart =
      range.first_at_ms !== null
        ? Math.max(range.from_ms, range.first_at_ms)
        : range.from_ms;
    return `自 ${formatSingleDayCn(effectiveStart)} 起`;
  }, [range]);

  const spanDays = Math.max(1, totals.span_days);
  const dailyAvgTokens = totals.total_tokens / spanDays;
  const dailyAvgRequests = totals.requests / spanDays;
  const avgTokensPerRequest =
    totals.requests > 0 ? totals.total_tokens / totals.requests : 0;
  const avgCostPerRequest =
    totals.requests > 0 ? totals.cost_usd / totals.requests : null;

  const tokenSpark = useMemo(() => spark.map((s) => s.tokens), [spark]);
  const reqSpark = useMemo(() => spark.map((s) => s.requests), [spark]);
  const costSpark = useMemo(() => spark.map((s) => s.cost_usd), [spark]);

  // 四段式缓存与组成条（读取 / 输入 / 输出 / 推理）
  const composition = useMemo(() => {
    const items = [
      {
        key: "cache_read",
        label: "读取",
        value: Math.max(0, totals.cache_read),
        colorVar: "var(--zf-chart-cache-read)",
      },
      {
        key: "input",
        label: "输入",
        value: Math.max(0, totals.input),
        colorVar: "var(--zf-chart-cache-input)",
      },
      {
        key: "output",
        label: "输出",
        value: Math.max(0, totals.output),
        colorVar: "var(--zf-chart-cache-output)",
      },
      {
        key: "reasoning",
        label: "推理",
        value: Math.max(0, totals.reasoning),
        colorVar: "var(--zf-chart-cache-reasoning)",
      },
    ];
    const sum = items.reduce((acc, item) => acc + item.value, 0);
    return {
      sum,
      items: items.map((item) => ({
        ...item,
        pct: sum > 0 ? (item.value / sum) * 100 : 0,
      })),
    };
  }, [totals.cache_read, totals.input, totals.output, totals.reasoning]);

  return (
    <div className="zf-usage-kpi-grid" aria-label="核心用量指标">
      {/* 1. Token */}
      <article className="zf-usage-card zf-usage-kpi-card">
        <div className="zf-usage-kpi-head">
          <span className="zf-usage-kpi-title">{t("ops.usage.kpiTokens")}</span>
          <span className="zf-usage-kpi-meta zf-tabular">{sinceLabel}</span>
        </div>

        <div className="zf-usage-kpi-main">
          <strong
            className="zf-usage-kpi-val zf-tabular"
            title={`精确总量：${formatExactNumber(totals.total_tokens)} token`}
          >
            {formatCompactTokens(totals.total_tokens)}
          </strong>
          <KpiMiniSpark values={tokenSpark} ariaLabel="Token 趋势微柱" />
        </div>

        <div className="zf-usage-kpi-foot zf-tabular">
          每天 {formatCompactTokens(dailyAvgTokens)} · 用了 {totals.active_days}/{spanDays} 天
        </div>
      </article>

      {/* 2. 请求数 */}
      <article className="zf-usage-card zf-usage-kpi-card">
        <div className="zf-usage-kpi-head">
          <span className="zf-usage-kpi-title">{t("ops.usage.kpiRequests")}</span>
          <span className="zf-usage-kpi-meta zf-tabular">{sinceLabel}</span>
        </div>

        <div className="zf-usage-kpi-main">
          <strong
            className="zf-usage-kpi-val zf-tabular"
            title={
              totals.unknown_requests > 0
                ? `总请求 ${formatExactNumber(totals.requests)} 次（含 ${formatExactNumber(
                    totals.unknown_requests
                  )} 次估算/未知用量请求）`
                : `总请求：${formatExactNumber(totals.requests)} 次`
            }
          >
            {formatCompactTokens(totals.requests)}
          </strong>
          <KpiMiniSpark
            values={reqSpark}
            ariaLabel="请求数趋势微柱"
            accentVar="var(--zf-chart-series-2)"
          />
        </div>

        <div className="zf-usage-kpi-foot zf-tabular">
          每天 {formatCompactTokens(dailyAvgRequests)} 次 · 每次{" "}
          {formatCompactTokens(avgTokensPerRequest)} token
        </div>
      </article>

      {/* 3. 估算费用 */}
      <article className="zf-usage-card zf-usage-kpi-card">
        <div className="zf-usage-kpi-head">
          <span className="zf-usage-kpi-title">{t("ops.usage.kpiCost")}</span>
          {range.prices_as_of && (
            <span
              className="zf-usage-kpi-meta zf-tabular"
              title={`内置 API 价目表更新日期：${range.prices_as_of}`}
            >
              价目 {range.prices_as_of}
            </span>
          )}
        </div>

        <div className="zf-usage-kpi-main">
          <strong
            className="zf-usage-kpi-val zf-tabular"
            title={`估算总费用：${formatUsd(totals.cost_usd, false)}`}
          >
            {formatUsd(totals.cost_usd, true)}
          </strong>
          <KpiMiniSpark
            values={costSpark}
            ariaLabel="估算费用趋势微柱"
            accentVar="var(--zf-chart-series-4)"
          />
        </div>

        <div className="zf-usage-kpi-foot zf-tabular">
          <span>每次请求 {formatUsd(avgCostPerRequest)}</span>
          {totals.unpriced_tokens > 0 && (
            <span
              className="zf-usage-kpi-unpriced"
              title={`共 ${formatExactNumber(
                totals.unpriced_tokens
              )} token 对应模型尚未收录于价目表，未计入估算费用`}
            >
              {" "}
              · {formatCompactTokens(totals.unpriced_tokens)} 没有价格
            </span>
          )}
        </div>
      </article>

      {/* 4. 来自缓存（四色构成条） */}
      <article className="zf-usage-card zf-usage-kpi-card">
        <div className="zf-usage-kpi-head">
          <span className="zf-usage-kpi-title">{t("ops.usage.kpiCache")}</span>
          <span
            className="zf-usage-kpi-saved zf-tabular"
            title={`命中提示词缓存估算节省费用：${formatUsd(totals.cache_saved_usd, false)}`}
          >
            节省 {formatUsd(totals.cache_saved_usd, true)}
          </span>
        </div>

        <div className="zf-usage-kpi-cache-body">
          <strong
            className="zf-usage-kpi-val zf-tabular"
            title={`缓存读取占总 Token 比例：${formatPercent(totals.cache_share, 2)}`}
          >
            {formatPercent(totals.cache_share)}
          </strong>

          <div className="zf-usage-cache-legend" aria-label="Token 构成图例">
            {composition.items.map((item) => (
              <span
                key={item.key}
                className="zf-usage-cache-legend-item"
                title={`${item.label}：${formatExactNumber(item.value)} token（${item.pct.toFixed(
                  1
                )}%）`}
              >
                <span
                  className="zf-usage-color-dot"
                  style={{ backgroundColor: item.colorVar }}
                />
                <span>{item.label}</span>
              </span>
            ))}
          </div>

          <div
            className="zf-usage-cache-bar"
            role="img"
            aria-label="缓存读取与输入输出推理构成条"
          >
            {composition.sum > 0 &&
              composition.items
                .filter((item) => item.value > 0)
                .map((item) => (
                  <div
                    key={item.key}
                    className="zf-usage-cache-bar-seg"
                    style={{
                      width: `${item.pct}%`,
                      backgroundColor: item.colorVar,
                    }}
                    title={`${item.label}：${formatCompactTokens(item.value)}（${item.pct.toFixed(
                      1
                    )}%）`}
                  />
                ))}
          </div>
        </div>

        <div
          className="zf-usage-kpi-foot zf-tabular"
          title={
            totals.cache_write_1h > 0
              ? `缓存读取 ${formatExactNumber(
                  totals.cache_read
                )} · 缓存写入 ${formatExactNumber(
                  totals.cache_write
                )}（其中 1h 写入 ${formatExactNumber(totals.cache_write_1h)}）`
              : `缓存读取 ${formatExactNumber(
                  totals.cache_read
                )} · 缓存写入 ${formatExactNumber(totals.cache_write)}`
          }
        >
          读取 {formatCompactTokens(totals.cache_read)} · 写入{" "}
          {formatCompactTokens(totals.cache_write)}
        </div>
      </article>
    </div>
  );
}
