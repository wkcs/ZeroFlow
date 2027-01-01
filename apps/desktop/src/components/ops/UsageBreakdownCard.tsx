import { useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronUp } from "lucide-react";
import type {
  RuntimeView,
  UsageBreakdownItem,
  UsageBreakdowns,
  UsageKind,
} from "../../types";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../../utils/runtimeDisplay";
import { ModelBrandIcon, RuntimeBrandIcon, SegmentedControl } from "../ui";
import {
  OTHER_SERIES_COLOR_VAR,
  formatCompactTokens,
  formatExactNumber,
  formatPercent,
  formatUsd,
  getKindDisplayLabel,
  getSeriesColorVar,
} from "./usageFormat";

export type BreakdownDimension = "models" | "projects" | "runtimes" | "kinds";

export interface UsageBreakdownCardProps {
  breakdowns: UsageBreakdowns;
  runtimeColorMap: Map<string, string>;
  runtimeConfigs: RuntimeView[];
  activeRuntimeFilter: string | null;
  activeModelFilter: string | null;
  activeProjectFilter: string | null;
  activeKindFilter: UsageKind | null;
  onDrilldown: (dimension: BreakdownDimension, item: UsageBreakdownItem) => void;
}

const DIMENSION_OPTIONS: Array<{ value: BreakdownDimension; label: string }> = [
  { value: "models", label: "模型" },
  { value: "projects", label: "项目" },
  { value: "runtimes", label: "运行时" },
  { value: "kinds", label: "类型" },
];

const DIMENSION_UNIT: Record<BreakdownDimension, string> = {
  models: "个模型",
  projects: "个项目",
  runtimes: "个运行时",
  kinds: "种类型",
};

function getProjectShortName(fullPath: string): string {
  const trimmed = fullPath.replace(/[\\/]+$/, "");
  if (!trimmed) return "未归属项目";
  const parts = trimmed.split(/[\\/]/);
  return parts[parts.length - 1] || trimmed;
}

interface DisplayRow {
  key: string;
  item: UsageBreakdownItem | null;
  isOther: boolean;
  otherCount: number;
  label: string;
  tooltip: string;
  isMono: boolean;
  colorVar: string;
  totalTokens: number;
  costUsd: number;
  unpricedTokens: number;
  share: number;
  requests: number;
}

/**
 * 四维占比明细卡：
 * - 顶部 SegmentedControl 切换 `模型 | 项目 | 运行时 | 类型`；
 * - 中部 104×104 空心 Donut SVG 与下方对齐排行表双向悬停联动；
 * - 默认折叠 Top 5 +「其他 N 项」，超过 5 项提供展开/收起；
 * - 点击具体行触发全页下钻过滤，模型与运行时严格遵循友好名称映射规范。
 */
export function UsageBreakdownCard({
  breakdowns,
  runtimeColorMap,
  runtimeConfigs,
  activeRuntimeFilter,
  activeModelFilter,
  activeProjectFilter,
  activeKindFilter,
  onDrilldown,
}: UsageBreakdownCardProps) {
  const [dimension, setDimension] = useState<BreakdownDimension>("models");
  const [expanded, setExpanded] = useState(false);
  const [hoveredKey, setHoveredKey] = useState<string | null>(null);

  // 切换维度时重置展开与悬停状态
  useEffect(() => {
    setExpanded(false);
    setHoveredKey(null);
  }, [dimension]);

  const rawItems = breakdowns[dimension] ?? [];

  const totals = useMemo(() => {
    let tokens = 0;
    let cost = 0;
    let unpriced = 0;
    for (const item of rawItems) {
      tokens += item.total_tokens;
      cost += item.cost_usd;
      unpriced += item.unpriced_tokens;
    }
    return { tokens, cost, unpriced };
  }, [rawItems]);

  const resolveDisplay = (
    item: UsageBreakdownItem
  ): { label: string; tooltip: string; isMono: boolean } => {
    if (dimension === "models") {
      const info = resolveModelDisplayInfo(
        runtimeConfigs,
        activeRuntimeFilter,
        item.id
      );
      return {
        label: info.label,
        tooltip: info.tooltip,
        isMono: !info.isFriendly,
      };
    }
    if (dimension === "runtimes") {
      const rtName = resolveRuntimeDisplayName(runtimeConfigs, item.id);
      const isFallback = rtName === item.id;
      return {
        label: rtName,
        tooltip: isFallback ? item.id : `${rtName} (${item.id})`,
        isMono: isFallback,
      };
    }
    if (dimension === "projects") {
      if (!item.id) {
        return { label: "未归属项目", tooltip: "未归属到具体本地项目目录", isMono: false };
      }
      return {
        label: getProjectShortName(item.id),
        tooltip: item.id,
        isMono: false,
      };
    }
    const kindLabel = getKindDisplayLabel(item.id);
    return {
      label: kindLabel,
      tooltip: kindLabel !== item.id ? `${kindLabel} (${item.id})` : item.id,
      isMono: false,
    };
  };

  const getItemColor = (item: UsageBreakdownItem, idx: number): string => {
    if (dimension === "runtimes") {
      return runtimeColorMap.get(item.id) ?? getSeriesColorVar(idx);
    }
    return getSeriesColorVar(idx);
  };

  // Donut 固定取 Top 5 + 其他（保证环图层次清晰克制）
  const donutSegments = useMemo<DisplayRow[]>(() => {
    const top: DisplayRow[] = rawItems.slice(0, 5).map((item, idx) => {
      const disp = resolveDisplay(item);
      return {
        key: item.id || "__empty__",
        item,
        isOther: false,
        otherCount: 0,
        label: disp.label,
        tooltip: disp.tooltip,
        isMono: disp.isMono,
        colorVar: getItemColor(item, idx),
        totalTokens: item.total_tokens,
        costUsd: item.cost_usd,
        unpricedTokens: item.unpriced_tokens,
        share: item.share,
        requests: item.requests,
      };
    });

    if (rawItems.length > 5) {
      const rest = rawItems.slice(5);
      const restTokens = rest.reduce((acc, i) => acc + i.total_tokens, 0);
      const restCost = rest.reduce((acc, i) => acc + i.cost_usd, 0);
      const restUnpriced = rest.reduce((acc, i) => acc + i.unpriced_tokens, 0);
      const restReqs = rest.reduce((acc, i) => acc + i.requests, 0);
      const restShare = totals.tokens > 0 ? restTokens / totals.tokens : 0;
      top.push({
        key: "__other__",
        item: null,
        isOther: true,
        otherCount: rest.length,
        label: `其他 ${rest.length} 项`,
        tooltip: `合并展示其余 ${rest.length} 项（共 ${formatExactNumber(restTokens)} token）`,
        isMono: false,
        colorVar: OTHER_SERIES_COLOR_VAR,
        totalTokens: restTokens,
        costUsd: restCost,
        unpricedTokens: restUnpriced,
        share: restShare,
        requests: restReqs,
      });
    }
    return top;
  }, [rawItems, dimension, runtimeConfigs, activeRuntimeFilter, runtimeColorMap, totals.tokens]);

  // 表格行：默认同 Top 5 + 其他；点击展开后显示全部真实条目
  const tableRows = useMemo<DisplayRow[]>(() => {
    if (!expanded) return donutSegments;
    return rawItems.map((item, idx) => {
      const disp = resolveDisplay(item);
      return {
        key: item.id || "__empty__",
        item,
        isOther: false,
        otherCount: 0,
        label: disp.label,
        tooltip: disp.tooltip,
        isMono: disp.isMono,
        colorVar: idx < 8 ? getItemColor(item, idx) : OTHER_SERIES_COLOR_VAR,
        totalTokens: item.total_tokens,
        costUsd: item.cost_usd,
        unpricedTokens: item.unpriced_tokens,
        share: item.share,
        requests: item.requests,
      };
    });
  }, [expanded, donutSegments, rawItems, dimension, runtimeConfigs, activeRuntimeFilter, runtimeColorMap]);

  const isRowSelected = (row: DisplayRow): boolean => {
    if (row.isOther || !row.item) return false;
    if (dimension === "models") return activeModelFilter === row.item.id;
    if (dimension === "projects") return Boolean(row.item.id) && activeProjectFilter === row.item.id;
    if (dimension === "runtimes") return activeRuntimeFilter === row.item.id;
    return activeKindFilter === row.item.id;
  };

  // 空心 Donut 参数（104x104，半径 40，描边 13）
  const donutSize = 104;
  const radius = 40;
  const circ = 2 * Math.PI * radius;

  const arcSlices = useMemo(() => {
    let offsetFrac = 0;
    return donutSegments
      .filter((seg) => seg.totalTokens > 0)
      .map((seg) => {
        const frac = totals.tokens > 0 ? seg.totalTokens / totals.tokens : 0;
        const dashLen = Math.max(0, frac * circ);
        const startOffset = -offsetFrac * circ;
        offsetFrac += frac;
        return {
          seg,
          dashLen,
          startOffset,
        };
      });
  }, [donutSegments, totals.tokens, circ]);

  const hoveredRow = useMemo(
    () =>
      hoveredKey
        ? tableRows.find((r) => r.key === hoveredKey) ??
          donutSegments.find((r) => r.key === hoveredKey) ??
          null
        : null,
    [hoveredKey, tableRows, donutSegments]
  );

  return (
    <section className="zf-usage-card zf-usage-panel-card zf-usage-breakdown-card" aria-label="多维用量明细">
      <div className="zf-usage-panel-head">
        <h3 className="zf-usage-panel-title">明细</h3>
        <SegmentedControl<BreakdownDimension>
          size="sm"
          value={dimension}
          options={DIMENSION_OPTIONS}
          onChange={setDimension}
        />
      </div>

      {/* 中部 Donut 与三行汇总 */}
      <div className="zf-usage-breakdown-hero">
        <div
          className="zf-usage-donut-wrap"
          onMouseLeave={() => setHoveredKey(null)}
        >
          <svg
            width={donutSize}
            height={donutSize}
            viewBox={`0 0 ${donutSize} ${donutSize}`}
            role="img"
            aria-label={`${DIMENSION_OPTIONS.find((d) => d.value === dimension)?.label}占比环形图`}
          >
            {/* 静音底环 */}
            <circle
              cx={donutSize / 2}
              cy={donutSize / 2}
              r={radius}
              fill="none"
              stroke="var(--zf-chart-grid)"
              strokeWidth={13}
            />

            {arcSlices.map(({ seg, dashLen, startOffset }) => {
              const isHovered = hoveredKey === seg.key;
              const isDimmed = hoveredKey !== null && !isHovered;
              return (
                <circle
                  key={seg.key}
                  cx={donutSize / 2}
                  cy={donutSize / 2}
                  r={radius}
                  fill="none"
                  stroke={seg.colorVar}
                  strokeWidth={isHovered ? 15 : 13}
                  strokeDasharray={`${Math.max(0.5, dashLen - 1)} ${circ}`}
                  strokeDashoffset={startOffset}
                  transform={`rotate(-90 ${donutSize / 2} ${donutSize / 2})`}
                  opacity={isDimmed ? 0.4 : 1}
                  className="zf-usage-donut-arc"
                  onMouseEnter={() => setHoveredKey(seg.key)}
                  onClick={() => {
                    if (!seg.isOther && seg.item && !(dimension === "projects" && !seg.item.id)) {
                      onDrilldown(dimension, seg.item);
                    }
                  }}
                />
              );
            })}
          </svg>
        </div>

        <div className="zf-usage-breakdown-summary">
          <strong
            className="zf-usage-breakdown-total zf-tabular"
            title={
              hoveredRow
                ? `${hoveredRow.label}：${formatExactNumber(hoveredRow.totalTokens)} token`
                : `总计 ${formatExactNumber(totals.tokens)} token`
            }
          >
            {hoveredRow
              ? formatCompactTokens(hoveredRow.totalTokens)
              : formatCompactTokens(totals.tokens)}
          </strong>
          <span className="zf-usage-breakdown-sub">
            {hoveredRow
              ? `${hoveredRow.label} · ${formatPercent(hoveredRow.share)}`
              : `${rawItems.length} ${DIMENSION_UNIT[dimension]}`}
          </span>
          <span className="zf-usage-breakdown-price zf-tabular">
            {hoveredRow
              ? `估算 ${formatUsd(hoveredRow.costUsd)} · ${formatExactNumber(hoveredRow.requests)} 次`
              : `按 API 价格 ${formatUsd(totals.cost, true)}`}
          </span>
        </div>
      </div>

      {/* 对齐明细表 */}
      {tableRows.length === 0 ? (
        <div className="zf-usage-chart-empty">暂无明细记录</div>
      ) : (
        <div className="zf-usage-breakdown-table" role="table" aria-label="用量明细排行">
          <div className="zf-usage-breakdown-thead" role="row">
            <span role="columnheader">名称</span>
            <span role="columnheader" className="is-num">
              Token
            </span>
            <span role="columnheader" className="is-num">
              费用
            </span>
            <span role="columnheader" className="is-num">
              占比
            </span>
          </div>

          <div
            className="zf-usage-breakdown-tbody"
            onMouseLeave={() => setHoveredKey(null)}
          >
            {tableRows.map((row) => {
              const clickable =
                !row.isOther &&
                Boolean(row.item) &&
                !(dimension === "projects" && !row.item?.id);
              const selected = isRowSelected(row);
              const isHovered = hoveredKey === row.key;
              const isDimmed = hoveredKey !== null && !isHovered;

              return (
                <button
                  key={row.key}
                  type="button"
                  role="row"
                  disabled={!clickable}
                  className={`zf-usage-breakdown-row ${clickable ? "is-clickable" : ""} ${
                    selected ? "is-selected" : ""
                  } ${isHovered ? "is-hovered" : ""} ${isDimmed ? "is-dimmed" : ""}`}
                  title={
                    clickable
                      ? `${row.tooltip} · ${formatExactNumber(
                          row.totalTokens
                        )} token（点击${selected ? "取消" : ""}下钻筛选）`
                      : row.tooltip
                  }
                  onMouseEnter={() => setHoveredKey(row.key)}
                  onClick={() => {
                    if (clickable && row.item) {
                      onDrilldown(dimension, row.item);
                    }
                  }}
                >
                  <span role="cell" className="zf-usage-breakdown-name-cell">
                    <span
                      className="zf-usage-color-dot"
                      style={{ backgroundColor: row.colorVar }}
                    />
                    {!row.isOther && row.item && dimension === "runtimes" && (
                      <RuntimeBrandIcon runtimeId={row.item.id} size={13} />
                    )}
                    {!row.isOther && row.item && dimension === "models" && (
                      <ModelBrandIcon modelId={row.item.id} modelName={row.label} size={13} />
                    )}
                    <span className={`zf-usage-breakdown-name ${row.isMono ? "zf-mono" : ""}`}>
                      {row.label}
                    </span>
                  </span>
                  <span role="cell" className="zf-usage-breakdown-num zf-tabular">
                    {formatCompactTokens(row.totalTokens)}
                  </span>
                  <span role="cell" className="zf-usage-breakdown-num zf-tabular">
                    {row.costUsd === 0 && row.unpricedTokens > 0
                      ? "—"
                      : formatUsd(row.costUsd, true)}
                  </span>
                  <span role="cell" className="zf-usage-breakdown-num zf-usage-breakdown-share zf-tabular">
                    {formatPercent(row.share)}
                  </span>
                </button>
              );
            })}
          </div>
        </div>
      )}

      {rawItems.length > 5 && (
        <div className="zf-usage-breakdown-foot">
          <button
            type="button"
            className="zf-usage-expand-btn"
            onClick={() => setExpanded((prev) => !prev)}
          >
            {expanded ? (
              <>
                <ChevronUp size={13} strokeWidth={1.5} />
                <span>收起明细</span>
              </>
            ) : (
              <>
                <ChevronDown size={13} strokeWidth={1.5} />
                <span>展开全部 {rawItems.length} 项</span>
              </>
            )}
          </button>
        </div>
      )}
    </section>
  );
}
