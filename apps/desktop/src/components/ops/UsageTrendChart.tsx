import { useEffect, useMemo, useRef, useState } from "react";
import type {
  RuntimeView,
  SeriesGranularity,
  UsageRuntimeTotal,
  UsageSeries,
} from "../../types";
import { resolveRuntimeDisplayName } from "../../utils/runtimeDisplay";
import { RuntimeBrandIcon } from "../ui";
import {
  OTHER_SERIES_COLOR_VAR,
  formatCompactTokens,
  formatDateRangeText,
  formatExactNumber,
  formatSingleDayCn,
  formatUsd,
  getSeriesColorVar,
} from "./usageFormat";

export interface UsageTrendChartProps {
  series: UsageSeries;
  byRuntimeTotals: UsageRuntimeTotal[];
  runtimeColorMap: Map<string, string>;
  runtimeConfigs: RuntimeView[];
}

const GRANULARITY_TITLES: Record<SeriesGranularity, string> = {
  hour: "每小时用量",
  day: "每日用量",
  week: "每周用量",
};

/** 计算干净易读的 Y 轴上界 */
function computeNiceMax(rawMax: number): number {
  if (!Number.isFinite(rawMax) || rawMax <= 0) return 100;
  const exp = Math.floor(Math.log10(rawMax));
  const base = 10 ** exp;
  const norm = rawMax / base;
  let niceNorm = 10;
  if (norm <= 1.2) niceNorm = 1.2;
  else if (norm <= 1.5) niceNorm = 1.5;
  else if (norm <= 2) niceNorm = 2;
  else if (norm <= 2.5) niceNorm = 2.5;
  else if (norm <= 3) niceNorm = 3;
  else if (norm <= 4) niceNorm = 4;
  else if (norm <= 5) niceNorm = 5;
  else if (norm <= 6) niceNorm = 6;
  else if (norm <= 8) niceNorm = 8;
  return niceNorm * base;
}

/**
 * 周期堆叠趋势柱状图：
 * - 标题随粒度自动切换（每小时用量 / 每日用量 / 每周用量）；
 * - 顶部运行时色点图例支持点击聚焦/恢复单一运行时；
 * - 1:1 像素级 SVG 渲染 3 条极细网格线、堆叠柱体、均值虚线、最高柱峰值标注与不裁切浮动 Tooltip。
 */
export function UsageTrendChart({
  series,
  byRuntimeTotals,
  runtimeColorMap,
  runtimeConfigs,
}: UsageTrendChartProps) {
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const [chartWidth, setChartWidth] = useState(640);
  const [focusedRuntime, setFocusedRuntime] = useState<string | null>(null);
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);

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

  // 数据切换后若聚焦的运行时已不在图例中，自动重置聚焦态
  useEffect(() => {
    if (
      focusedRuntime &&
      !byRuntimeTotals.some((rt) => rt.runtime_id === focusedRuntime)
    ) {
      setFocusedRuntime(null);
    }
  }, [byRuntimeTotals, focusedRuntime]);

  const orderedRuntimes = useMemo(
    () => byRuntimeTotals.map((r) => r.runtime_id),
    [byRuntimeTotals]
  );

  // 根据是否聚焦单一运行时计算每个柱体的分项堆叠、峰值与周期均值
  const computed = useMemo(() => {
    const pts = series.points;
    let peakTokens = 0;
    let peakIdx = -1;
    let sumTokens = 0;
    let activeCount = 0;

    const bars = pts.map((pt, idx) => {
      const segments: Array<{ runtimeId: string; value: number; color: string }> = [];
      let total = 0;

      if (focusedRuntime) {
        const val = pt.by_runtime[focusedRuntime] ?? 0;
        if (val > 0) {
          segments.push({
            runtimeId: focusedRuntime,
            value: val,
            color: runtimeColorMap.get(focusedRuntime) ?? getSeriesColorVar(0),
          });
          total = val;
        }
      } else {
        const covered = new Set<string>();
        // 按总体降序堆叠，最大的运行时在底部，图形更稳重
        for (const rtId of orderedRuntimes) {
          const val = pt.by_runtime[rtId] ?? 0;
          covered.add(rtId);
          if (val > 0) {
            segments.push({
              runtimeId: rtId,
              value: val,
              color: runtimeColorMap.get(rtId) ?? OTHER_SERIES_COLOR_VAR,
            });
            total += val;
          }
        }
        // 兜底：若存在未出现在 byRuntimeTotals 的零星运行时键
        for (const [rtId, val] of Object.entries(pt.by_runtime)) {
          if (!covered.has(rtId) && val > 0) {
            segments.push({
              runtimeId: rtId,
              value: val,
              color: runtimeColorMap.get(rtId) ?? OTHER_SERIES_COLOR_VAR,
            });
            total += val;
          }
        }
        // 若分项映射为空但 total_tokens > 0（极端兼容情况）
        if (segments.length === 0 && pt.total_tokens > 0) {
          segments.push({
            runtimeId: "other",
            value: pt.total_tokens,
            color: OTHER_SERIES_COLOR_VAR,
          });
          total = pt.total_tokens;
        }
      }

      sumTokens += total;
      if (total > 0) activeCount += 1;
      if (total > peakTokens) {
        peakTokens = total;
        peakIdx = idx;
      }

      return {
        point: pt,
        total,
        segments,
      };
    });

    const avgTokens =
      focusedRuntime !== null
        ? pts.length > 0
          ? sumTokens / pts.length
          : 0
        : series.avg_tokens;
    const peakLabel = peakIdx >= 0 ? pts[peakIdx].label : series.peak_label;

    return {
      bars,
      peakTokens,
      peakIdx,
      peakLabel,
      avgTokens,
      activePeriods: focusedRuntime !== null ? activeCount : series.active_periods,
      totalPeriods: pts.length,
    };
  }, [series, focusedRuntime, orderedRuntimes, runtimeColorMap]);

  const height = 228;
  const padTop = 26;
  const padRight = 14;
  const padBottom = 28;
  const padLeft = 48;
  const plotW = Math.max(80, chartWidth - padLeft - padRight);
  const plotH = height - padTop - padBottom;

  const yMax = computeNiceMax(Math.max(computed.peakTokens, computed.avgTokens));
  const yTicks = [0, yMax * 0.5, yMax];

  const barCount = Math.max(1, computed.bars.length);
  const slotW = plotW / barCount;
  const barW = Math.max(3, Math.min(28, slotW * 0.64));

  // X 轴稀疏刻度：确保相邻标签有足够空间不重叠
  const maxXLabels = Math.max(3, Math.floor(plotW / 68));
  const xStep = Math.max(1, Math.ceil(barCount / maxXLabels));

  const avgY =
    computed.avgTokens > 0
      ? padTop + plotH * (1 - Math.min(1, computed.avgTokens / yMax))
      : null;

  const hoveredBar =
    hoveredIdx !== null && hoveredIdx >= 0 && hoveredIdx < computed.bars.length
      ? computed.bars[hoveredIdx]
      : null;

  const tooltipStyle = useMemo(() => {
    if (hoveredIdx === null || barCount <= 0) return undefined;
    const centerX = padLeft + (hoveredIdx + 0.5) * slotW;
    const onRightHalf = centerX > padLeft + plotW * 0.56;
    return onRightHalf
      ? { right: `${Math.max(10, chartWidth - centerX + 10)}px`, top: "10px" }
      : { left: `${Math.max(10, centerX + 10)}px`, top: "10px" };
  }, [hoveredIdx, barCount, slotW, plotW, chartWidth]);

  const formatTooltipRange = (startMs: number, endMs: number, label: string): string => {
    if (series.granularity === "hour") {
      return `${formatSingleDayCn(startMs)} · ${label}`;
    }
    if (series.granularity === "week") {
      return `周区间 ${formatDateRangeText(startMs, endMs)}`;
    }
    return formatSingleDayCn(startMs);
  };

  return (
    <section className="zf-usage-card zf-usage-panel-card" aria-label="周期用量趋势">
      <div className="zf-usage-panel-head">
        <div className="zf-usage-panel-title-wrap">
          <h3 className="zf-usage-panel-title">
            {GRANULARITY_TITLES[series.granularity] ?? "周期用量"}
          </h3>
          {focusedRuntime && (
            <button
              type="button"
              className="zf-usage-inline-reset"
              style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
              onClick={() => setFocusedRuntime(null)}
            >
              <span>仅看</span>
              <RuntimeBrandIcon runtimeId={focusedRuntime} size={12} />
              <span>{resolveRuntimeDisplayName(runtimeConfigs, focusedRuntime)} · 恢复全部</span>
            </button>
          )}
        </div>

        {/* 多运行时色点图例 + 周期均值虚线图例 */}
        <div className="zf-usage-trend-legend" role="list" aria-label="运行时图例">
          {byRuntimeTotals.slice(0, 8).map((rt) => {
            const name = resolveRuntimeDisplayName(runtimeConfigs, rt.runtime_id);
            const isFallback = name === rt.runtime_id;
            const color = runtimeColorMap.get(rt.runtime_id) ?? OTHER_SERIES_COLOR_VAR;
            const isFocused = focusedRuntime === rt.runtime_id;
            const isDimmed = focusedRuntime !== null && !isFocused;
            return (
              <button
                key={rt.runtime_id}
                type="button"
                role="listitem"
                aria-pressed={isFocused}
                className={`zf-usage-legend-pill ${isFocused ? "is-focused" : ""} ${
                  isDimmed ? "is-dimmed" : ""
                }`}
                title={`${
                  isFallback ? rt.runtime_id : `${name} (${rt.runtime_id})`
                } · ${formatExactNumber(rt.total_tokens)} token（点击聚焦，再次点击恢复全部）`}
                onClick={() =>
                  setFocusedRuntime((prev) =>
                    prev === rt.runtime_id ? null : rt.runtime_id
                  )
                }
              >
                <span
                  className="zf-usage-color-dot"
                  style={{ backgroundColor: color }}
                />
                <RuntimeBrandIcon runtimeId={rt.runtime_id} size={13} />
                <span className={isFallback ? "zf-mono" : ""}>{name}</span>
                <span className="zf-usage-legend-val zf-tabular">
                  {formatCompactTokens(rt.total_tokens)}
                </span>
              </button>
            );
          })}

          {computed.avgTokens > 0 && (
            <span className="zf-usage-legend-avg" title="统计区间内各周期平均 Token 用量">
              <span className="zf-usage-legend-dash" aria-hidden="true" />
              <span>周期均值</span>
            </span>
          )}
        </div>
      </div>

      {/* 堆叠柱状图绘图区 */}
      <div
        ref={wrapRef}
        className="zf-usage-chart-stage"
        onMouseLeave={() => setHoveredIdx(null)}
      >
        {computed.bars.length === 0 ? (
          <div className="zf-usage-chart-empty">当前筛选区间内暂无用量数据</div>
        ) : (
          <svg
            className="zf-usage-svg"
            width={chartWidth}
            height={height}
            viewBox={`0 0 ${chartWidth} ${height}`}
            role="img"
            aria-label={`${GRANULARITY_TITLES[series.granularity]}堆叠柱状图`}
          >
            {/* 3 条极细水平网格线 + Y 轴简写刻度 */}
            {yTicks.map((tick, i) => {
              const y = padTop + plotH * (1 - tick / yMax);
              return (
                <g key={i}>
                  <line
                    x1={padLeft}
                    y1={y}
                    x2={padLeft + plotW}
                    y2={y}
                    stroke="var(--zf-chart-grid)"
                    strokeWidth={1}
                  />
                  <text
                    x={padLeft - 8}
                    y={y + 4}
                    textAnchor="end"
                    className="zf-usage-axis-text zf-tabular"
                  >
                    {tick === 0 ? "0" : formatCompactTokens(tick)}
                  </text>
                </g>
              );
            })}

            {/* 悬停列背景高亮 */}
            {hoveredIdx !== null && hoveredIdx < computed.bars.length && (
              <rect
                x={padLeft + hoveredIdx * slotW}
                y={padTop}
                width={slotW}
                height={plotH}
                rx={4}
                fill="var(--zf-bg-hover)"
              />
            )}

            {/* 堆叠柱体 */}
            {computed.bars.map((bar, idx) => {
              const x = padLeft + idx * slotW + (slotW - barW) / 2;
              const baseY = padTop + plotH;
              let accY = baseY;
              const isPeak = idx === computed.peakIdx && bar.total > 0;
              const isHovered = hoveredIdx === idx;
              const totalH = bar.total > 0 ? Math.max(2, (bar.total / yMax) * plotH) : 0;
              const topY = baseY - totalH;
              const clipId = `zf-trend-bar-${idx}`;

              return (
                <g
                  key={bar.point.key}
                  onMouseEnter={() => setHoveredIdx(idx)}
                  className="zf-usage-bar-col"
                >
                  {/* 全高命中区，保证极矮柱子也能轻松悬停 */}
                  <rect
                    x={padLeft + idx * slotW}
                    y={padTop}
                    width={slotW}
                    height={plotH}
                    fill="transparent"
                  />

                  {bar.total > 0 && (
                    <>
                      <defs>
                        <clipPath id={clipId}>
                          <rect
                            x={x}
                            y={topY}
                            width={barW}
                            height={totalH}
                            rx={Math.min(3, barW / 2)}
                          />
                        </clipPath>
                      </defs>

                      <g
                        clipPath={`url(#${clipId})`}
                        opacity={hoveredIdx !== null && !isHovered ? 0.62 : 1}
                      >
                        {bar.segments.map((seg) => {
                          const segH = (seg.value / bar.total) * totalH;
                          accY -= segH;
                          return (
                            <rect
                              key={seg.runtimeId}
                              x={x}
                              y={accY}
                              width={barW}
                              height={segH + 0.4}
                              fill={seg.color}
                            />
                          );
                        })}
                      </g>
                    </>
                  )}

                  {/* 最高柱顶部峰值数值标注 */}
                  {isPeak && (
                    <text
                      x={Math.max(
                        padLeft + 24,
                        Math.min(padLeft + plotW - 24, x + barW / 2)
                      )}
                      y={Math.max(13, topY - 7)}
                      textAnchor="middle"
                      className="zf-usage-peak-label zf-tabular"
                    >
                      {formatCompactTokens(bar.total)}
                    </text>
                  )}

                  {/* X 轴稀疏刻度 */}
                  {(idx % xStep === 0 || idx === computed.bars.length - 1) && (
                    <text
                      x={x + barW / 2}
                      y={height - 8}
                      textAnchor={
                        idx === 0
                          ? "start"
                          : idx === computed.bars.length - 1
                            ? "end"
                            : "middle"
                      }
                      className="zf-usage-axis-text zf-tabular"
                    >
                      {bar.point.label}
                    </text>
                  )}
                </g>
              );
            })}

            {/* 全宽周期均值虚线标尺 */}
            {avgY !== null && (
              <line
                x1={padLeft}
                y1={avgY}
                x2={padLeft + plotW}
                y2={avgY}
                stroke="var(--zf-chart-avg-line)"
                strokeWidth={1.2}
                strokeDasharray="4 4"
                pointerEvents="none"
              />
            )}
          </svg>
        )}

        {/* 悬浮详情 Tooltip */}
        {hoveredBar && tooltipStyle && (
          <div className="zf-usage-tooltip" style={tooltipStyle} role="tooltip">
            <div className="zf-usage-tooltip-title zf-tabular">
              {formatTooltipRange(
                hoveredBar.point.start_ms,
                hoveredBar.point.end_ms,
                hoveredBar.point.label
              )}
            </div>
            <div className="zf-usage-tooltip-summary zf-tabular">
              <strong>{formatCompactTokens(hoveredBar.total)}</strong>
              <span>
                {formatExactNumber(hoveredBar.point.requests)} 次请求 ·{" "}
                {formatUsd(hoveredBar.point.cost_usd)}
              </span>
            </div>
            {hoveredBar.segments.length > 0 && (
              <div className="zf-usage-tooltip-list">
                {hoveredBar.segments.slice(0, 6).map((seg) => {
                  const rtName =
                    seg.runtimeId === "other"
                      ? "其他"
                      : resolveRuntimeDisplayName(runtimeConfigs, seg.runtimeId);
                  return (
                    <div key={seg.runtimeId} className="zf-usage-tooltip-row">
                      <span className="zf-usage-tooltip-name">
                        <span
                          className="zf-usage-color-dot"
                          style={{ backgroundColor: seg.color }}
                        />
                        {seg.runtimeId !== "other" && (
                          <RuntimeBrandIcon runtimeId={seg.runtimeId} size={12} />
                        )}
                        <span>{rtName}</span>
                      </span>
                      <span className="zf-tabular">{formatCompactTokens(seg.value)}</span>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </div>

      {/* 底部沉静一行摘要 */}
      <div className="zf-usage-panel-foot zf-tabular">
        {computed.peakTokens > 0 && computed.peakLabel ? (
          <>
            最忙 {computed.peakLabel} · 峰值 {formatCompactTokens(computed.peakTokens)} ·{" "}
            {computed.totalPeriods} 个周期中有 {computed.activePeriods} 个有用量 · 周期均值{" "}
            {formatCompactTokens(computed.avgTokens)}
          </>
        ) : (
          "当前筛选范围内暂无活跃周期"
        )}
      </div>
    </section>
  );
}
