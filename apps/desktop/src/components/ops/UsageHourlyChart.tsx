import { useEffect, useMemo, useRef, useState } from "react";
import type { UsageHourlyDistribution } from "../../types";
import {
  formatCompactTokens,
  formatExactNumber,
  formatPercent,
  formatUsd,
} from "./usageFormat";

export interface UsageHourlyChartProps {
  hourly: UsageHourlyDistribution;
}

function padHour(h: number): string {
  const safe = ((Math.trunc(h) % 24) + 24) % 24;
  return safe < 10 ? `0${safe}` : String(safe);
}

function isHourInPeak(hour: number, peakStart: number, peakEnd: number): boolean {
  if (peakStart <= peakEnd) {
    return hour >= peakStart && hour <= peakEnd;
  }
  return hour >= peakStart || hour <= peakEnd;
}

/**
 * 24 小时节律分布柱状图：
 * - 渲染 0–23 时 24 根圆角顶柱；
 * - 使用 `--zf-chart-peak-band` 自动标示连续高峰时段背景带；
 * - 悬停展示单小时 Token、请求数、估算费用与全天占比。
 */
export function UsageHourlyChart({ hourly }: UsageHourlyChartProps) {
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const [chartWidth, setChartWidth] = useState(360);
  const [hoveredHour, setHoveredHour] = useState<number | null>(null);

  useEffect(() => {
    const el = wrapRef.current;
    if (!el) return;
    const updateWidth = () => {
      const w = Math.floor(el.getBoundingClientRect().width);
      if (w > 120) setChartWidth(w);
    };
    updateWidth();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(updateWidth);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const buckets = useMemo(() => {
    const map = new Map(hourly.hours.map((b) => [b.hour, b]));
    return Array.from({ length: 24 }, (_, hour) => {
      return (
        map.get(hour) ?? {
          hour,
          total_tokens: 0,
          requests: 0,
          cost_usd: 0,
          share: 0,
        }
      );
    });
  }, [hourly.hours]);

  const maxTokens = useMemo(
    () => Math.max(1, ...buckets.map((b) => b.total_tokens)),
    [buckets]
  );
  const hasData = buckets.some((b) => b.total_tokens > 0);

  const height = 170;
  const padTop = 14;
  const padRight = 8;
  const padBottom = 24;
  const padLeft = 40;
  const plotW = Math.max(80, chartWidth - padLeft - padRight);
  const plotH = height - padTop - padBottom;
  const slotW = plotW / 24;
  const barW = Math.max(4, Math.min(14, slotW * 0.64));

  // 计算高峰背景带矩形区间（兼容跨午夜窗口）
  const peakBands = useMemo(() => {
    if (!hasData || hourly.peak_tokens <= 0) return [];
    const start = Math.max(0, Math.min(23, hourly.peak_start));
    const end = Math.max(0, Math.min(23, hourly.peak_end));
    if (start <= end) {
      return [{ from: start, to: end }];
    }
    return [
      { from: start, to: 23 },
      { from: 0, to: end },
    ];
  }, [hasData, hourly.peak_tokens, hourly.peak_start, hourly.peak_end]);

  const hoveredBucket =
    hoveredHour !== null && hoveredHour >= 0 && hoveredHour < 24
      ? buckets[hoveredHour]
      : null;

  const tooltipStyle = useMemo(() => {
    if (hoveredHour === null) return undefined;
    const centerX = padLeft + (hoveredHour + 0.5) * slotW;
    const onRightHalf = hoveredHour >= 13;
    return onRightHalf
      ? { right: `${Math.max(8, chartWidth - centerX + 10)}px`, top: "8px" }
      : { left: `${Math.max(8, centerX + 10)}px`, top: "8px" };
  }, [hoveredHour, slotW, chartWidth]);

  const peakRangeLabel =
    hasData && hourly.peak_tokens > 0
      ? `高峰 ${padHour(hourly.peak_start)}:00–${padHour((hourly.peak_end + 1) % 24)}:00 · 占 ${formatPercent(
          hourly.peak_share
        )}`
      : "本地时区 0–23 时";

  const xTicks = new Set([0, 6, 12, 18, 23]);

  return (
    <section className="zf-usage-card zf-usage-panel-card" aria-label="24 小时用量分布">
      <div className="zf-usage-panel-head">
        <h3 className="zf-usage-panel-title">按小时的分布</h3>
        <span className="zf-usage-panel-subtitle zf-tabular">{peakRangeLabel}</span>
      </div>

      <div
        ref={wrapRef}
        className="zf-usage-chart-stage"
        onMouseLeave={() => setHoveredHour(null)}
      >
        <svg
          className="zf-usage-svg"
          width={chartWidth}
          height={height}
          viewBox={`0 0 ${chartWidth} ${height}`}
          role="img"
          aria-label="全天 24 小时用量分布柱状图"
        >
          {/* 高峰时段柔和背景色带 */}
          {peakBands.map((band, idx) => (
            <rect
              key={idx}
              x={padLeft + band.from * slotW}
              y={padTop}
              width={(band.to - band.from + 1) * slotW}
              height={plotH}
              rx={4}
              fill="var(--zf-chart-peak-band)"
            />
          ))}

          {/* 3 条极细网格线 + Y 轴简写刻度 */}
          {[0, 0.5, 1].map((ratio, idx) => {
            const y = padTop + plotH * (1 - ratio);
            const val = hasData ? maxTokens * ratio : 0;
            return (
              <g key={idx}>
                <line
                  x1={padLeft}
                  y1={y}
                  x2={padLeft + plotW}
                  y2={y}
                  stroke="var(--zf-chart-grid)"
                  strokeWidth={1}
                />
                <text
                  x={padLeft - 6}
                  y={y + 4}
                  textAnchor="end"
                  className="zf-usage-axis-text zf-tabular"
                >
                  {ratio === 0 ? "0" : hasData ? formatCompactTokens(val) : ""}
                </text>
              </g>
            );
          })}

          {/* 24 根柱体 */}
          {buckets.map((bucket) => {
            const x = padLeft + bucket.hour * slotW + (slotW - barW) / 2;
            const barH =
              bucket.total_tokens > 0
                ? Math.max(3, (bucket.total_tokens / maxTokens) * plotH)
                : 1.5;
            const y = padTop + plotH - barH;
            const inPeak =
              hasData &&
              hourly.peak_tokens > 0 &&
              isHourInPeak(bucket.hour, hourly.peak_start, hourly.peak_end);
            const isHovered = hoveredHour === bucket.hour;
            const fill = isHovered
              ? "var(--zf-accent)"
              : inPeak
                ? "var(--zf-chart-series-1)"
                : "var(--zf-chart-bar-muted)";

            return (
              <g
                key={bucket.hour}
                className="zf-usage-bar-col"
                onMouseEnter={() => setHoveredHour(bucket.hour)}
              >
                <rect
                  x={padLeft + bucket.hour * slotW}
                  y={padTop}
                  width={slotW}
                  height={plotH}
                  fill="transparent"
                />
                <rect
                  x={x}
                  y={y}
                  width={barW}
                  height={barH}
                  rx={Math.min(2.5, barW / 2)}
                  fill={fill}
                  opacity={hoveredHour !== null && !isHovered ? 0.55 : 1}
                />
                {xTicks.has(bucket.hour) && (
                  <text
                    x={x + barW / 2}
                    y={height - 6}
                    textAnchor="middle"
                    className="zf-usage-axis-text zf-tabular"
                  >
                    {padHour(bucket.hour)}
                  </text>
                )}
              </g>
            );
          })}
        </svg>

        {hoveredBucket && tooltipStyle && (
          <div className="zf-usage-tooltip" style={tooltipStyle} role="tooltip">
            <div className="zf-usage-tooltip-title zf-tabular">
              {padHour(hoveredBucket.hour)}:00 – {padHour(hoveredBucket.hour)}:59
            </div>
            <div className="zf-usage-tooltip-summary zf-tabular">
              <strong>{formatCompactTokens(hoveredBucket.total_tokens)}</strong>
              <span>
                占 {formatPercent(hoveredBucket.share)} ·{" "}
                {formatExactNumber(hoveredBucket.requests)} 次 ·{" "}
                {formatUsd(hoveredBucket.cost_usd)}
              </span>
            </div>
          </div>
        )}
      </div>

      <div className="zf-usage-panel-foot zf-tabular">
        {hasData && hourly.peak_tokens > 0
          ? `最活跃时段 ${padHour(hourly.peak_start)}:00–${padHour(
              (hourly.peak_end + 1) % 24
            )}:00 · 累计 ${formatCompactTokens(hourly.peak_tokens)} token`
          : "当前筛选范围内暂无小时分布记录"}
      </div>
    </section>
  );
}
