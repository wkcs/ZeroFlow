import { useMemo, useState } from "react";
import type { UsageActivityDay } from "../../types";
import {
  formatCompactTokens,
  formatExactNumber,
  formatUsd,
} from "./usageFormat";

export interface UsageActivityHeatmapProps {
  days: UsageActivityDay[];
}

const WEEKDAYS_CN = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"] as const;

interface ParsedHeatCell {
  day: UsageActivityDay;
  col: number;
  row: number;
  year: number;
  month: number;
  dateNum: number;
}

/** 解析 YYYY-MM-DD 为本地日期分量及周一=0..周日=6 索引，消除跨平台约定歧义 */
function parseIsoDay(dateKey: string): {
  year: number;
  month: number;
  dateNum: number;
  mondayIndex: number;
} | null {
  const parts = dateKey.split("-").map(Number);
  if (parts.length !== 3 || parts.some((n) => !Number.isFinite(n))) return null;
  const [year, month, dateNum] = parts;
  const dt = new Date(year, month - 1, dateNum);
  const mondayIndex = (dt.getDay() + 6) % 7;
  return { year, month, dateNum, mondayIndex };
}

/**
 * 近 12 个月活动热力图（52–53 周 × 7 天）：
 * - 严格使用 `--zf-chart-heat-0..4` 5 阶单色调阶梯；
 * - 左侧标注周一/周三/周五，顶部自动排布 1月..12月；
 * - 今日方格带细描边，悬停显示该日精确日期、Token、请求数与估算费用。
 */
export function UsageActivityHeatmap({ days }: UsageActivityHeatmapProps) {
  const [hoveredCell, setHoveredCell] = useState<ParsedHeatCell | null>(null);

  const layout = useMemo(() => {
    if (days.length === 0) {
      return {
        cells: [] as ParsedHeatCell[],
        weeksCount: 52,
        monthLabels: [] as Array<{ col: number; label: string }>,
        activeDays: 0,
        totalTokens: 0,
      };
    }

    const firstParsed = parseIsoDay(days[0].date);
    const leadingOffset = firstParsed ? firstParsed.mondayIndex : 0;

    const cells: ParsedHeatCell[] = [];
    const monthLabels: Array<{ col: number; label: string }> = [];
    let lastLabeledMonth = -1;
    let lastLabeledCol = -99;
    let activeDays = 0;
    let totalTokens = 0;

    days.forEach((day, idx) => {
      const parsed = parseIsoDay(day.date);
      const linear = leadingOffset + idx;
      const col = Math.floor(linear / 7);
      const row = parsed ? parsed.mondayIndex : linear % 7;

      if (day.total_tokens > 0) {
        activeDays += 1;
        totalTokens += day.total_tokens;
      }

      const month = parsed ? parsed.month : 1;
      const year = parsed ? parsed.year : 2026;
      const dateNum = parsed ? parsed.dateNum : 1;

      // 在每个自然月首次进入新列（且与前一个月份标签间隔 >= 3 列）时绘制月份刻度
      if (month !== lastLabeledMonth && col - lastLabeledCol >= 3) {
        monthLabels.push({ col, label: `${month}月` });
        lastLabeledMonth = month;
        lastLabeledCol = col;
      }

      cells.push({
        day,
        col,
        row,
        year,
        month,
        dateNum,
      });
    });

    const weeksCount = Math.max(
      1,
      cells.length > 0 ? cells[cells.length - 1].col + 1 : 52
    );

    return {
      cells,
      weeksCount,
      monthLabels,
      activeDays,
      totalTokens,
    };
  }, [days]);

  const cellSize = 11;
  const cellGap = 3;
  const step = cellSize + cellGap;
  const padLeft = 32;
  const padTop = 20;
  const padRight = 6;
  const padBottom = 6;
  const svgW = padLeft + layout.weeksCount * step - cellGap + padRight;
  const svgH = padTop + 7 * step - cellGap + padBottom;

  const tooltipStyle = useMemo(() => {
    if (!hoveredCell) return undefined;
    const colRatio = hoveredCell.col / Math.max(1, layout.weeksCount);
    const onRightHalf = colRatio > 0.56;
    const pctX = Math.max(4, Math.min(96, colRatio * 100));
    return onRightHalf
      ? { right: `${Math.max(8, 100 - pctX + 2)}%`, top: "6px" }
      : { left: `${Math.max(8, pctX + 2)}%`, top: "6px" };
  }, [hoveredCell, layout.weeksCount]);

  return (
    <section className="zf-usage-card zf-usage-panel-card" aria-label="近 12 个月活动热力图">
      <div className="zf-usage-panel-head">
        <div className="zf-usage-panel-title-wrap">
          <h3 className="zf-usage-panel-title">活动</h3>
          <span className="zf-usage-panel-subtitle">近 12 个月</span>
        </div>

        <div className="zf-usage-heat-legend" aria-label="活动强度图例">
          <span>少</span>
          {[0, 1, 2, 3, 4].map((lv) => (
            <span
              key={lv}
              className="zf-usage-heat-swatch"
              style={{ backgroundColor: `var(--zf-chart-heat-${lv})` }}
            />
          ))}
          <span>多</span>
        </div>
      </div>

      <div
        className="zf-usage-heatmap-stage"
        onMouseLeave={() => setHoveredCell(null)}
      >
        {layout.cells.length === 0 ? (
          <div className="zf-usage-chart-empty">暂无近 12 个月活动记录</div>
        ) : (
          <svg
            className="zf-usage-heatmap-svg"
            viewBox={`0 0 ${svgW} ${svgH}`}
            preserveAspectRatio="xMidYMid meet"
            role="img"
            aria-label="近 12 个月每日 Token 活跃度热力图"
          >
            {/* 顶部月份横轴 */}
            {layout.monthLabels.map((m) => (
              <text
                key={`${m.col}-${m.label}`}
                x={padLeft + m.col * step}
                y={12}
                textAnchor="start"
                className="zf-usage-axis-text"
              >
                {m.label}
              </text>
            ))}

            {/* 左侧周一 / 周三 / 周五纵轴 */}
            {[
              { row: 0, label: "周一" },
              { row: 2, label: "周三" },
              { row: 4, label: "周五" },
            ].map((w) => (
              <text
                key={w.row}
                x={padLeft - 6}
                y={padTop + w.row * step + cellSize - 2}
                textAnchor="end"
                className="zf-usage-axis-text"
              >
                {w.label}
              </text>
            ))}

            {/* 52–53 周 × 7 天方格 */}
            {layout.cells.map((cell) => {
              const level = Math.max(0, Math.min(4, Math.round(cell.day.level)));
              const x = padLeft + cell.col * step;
              const y = padTop + cell.row * step;
              const isHovered = hoveredCell?.day.date === cell.day.date;
              return (
                <rect
                  key={cell.day.date}
                  x={x}
                  y={y}
                  width={cellSize}
                  height={cellSize}
                  rx={2.5}
                  fill={`var(--zf-chart-heat-${level})`}
                  stroke={
                    isHovered
                      ? "var(--zf-text-strong)"
                      : cell.day.is_today
                        ? "var(--zf-text-secondary)"
                        : "none"
                  }
                  strokeWidth={isHovered || cell.day.is_today ? 1.2 : 0}
                  className="zf-usage-heat-cell"
                  onMouseEnter={() => setHoveredCell(cell)}
                />
              );
            })}
          </svg>
        )}

        {hoveredCell && tooltipStyle && (
          <div className="zf-usage-tooltip" style={tooltipStyle} role="tooltip">
            <div className="zf-usage-tooltip-title zf-tabular">
              {hoveredCell.year}年{hoveredCell.month}月{hoveredCell.dateNum}日{" "}
              {WEEKDAYS_CN[hoveredCell.row] ?? ""}
              {hoveredCell.day.is_today ? "（今日）" : ""}
            </div>
            <div className="zf-usage-tooltip-summary zf-tabular">
              <strong>{formatCompactTokens(hoveredCell.day.total_tokens)}</strong>
              <span>
                {formatExactNumber(hoveredCell.day.requests)} 次请求 ·{" "}
                {formatUsd(hoveredCell.day.cost_usd)}
              </span>
            </div>
          </div>
        )}
      </div>

      <div className="zf-usage-panel-foot zf-tabular">
        近 12 个月活跃 {formatExactNumber(layout.activeDays)} 天 · 累计{" "}
        {formatCompactTokens(layout.totalTokens)} token
      </div>
    </section>
  );
}
