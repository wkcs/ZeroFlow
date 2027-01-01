import { useMemo, useRef, useState } from "react";
import {
  CalendarRange,
  Download,
  FileJson,
  FileSpreadsheet,
  RefreshCw,
  Settings,
  X,
} from "lucide-react";
import type {
  ExportFormat,
  RuntimeView,
  UsageKind,
  UsageRangePreset,
  UsageScope,
} from "../../types";
import {
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../../utils/runtimeDisplay";
import {
  Button,
  DropdownMenu,
  ModelBrandIcon,
  Popover,
  RuntimeBrandIcon,
  RuntimeBrandLabel,
  SegmentedControl,
  Select,
  toast,
} from "../ui";
import { getKindDisplayLabel } from "./usageFormat";

export interface UsageCustomDateRange {
  fromMs: number;
  toMs: number;
}

export interface UsageDrilldownFilter {
  model: string | null;
  projectPath: string | null;
  kind: UsageKind | null;
}

export interface UsageToolbarProps {
  rangePreset: UsageRangePreset;
  customRange: UsageCustomDateRange | null;
  onChangeRange: (preset: UsageRangePreset, custom?: UsageCustomDateRange | null) => void;
  runtimeFilter: string | null;
  onChangeRuntimeFilter: (runtimeId: string | null) => void;
  availableRuntimes: string[];
  runtimeConfigs: RuntimeView[];
  scope: UsageScope;
  onChangeScope: (scope: UsageScope) => void;
  rangeText: string;
  scanning: boolean;
  refreshing: boolean;
  exporting: boolean;
  onRefresh: () => void;
  onExport: (format: ExportFormat) => void;
  onOpenUsageSettings?: () => void;
  activeDrilldown: UsageDrilldownFilter;
  onRemoveDrilldownKey: (key: "runtime" | "model" | "project" | "kind") => void;
  onClearAllDrilldowns: () => void;
}

const PRESET_OPTIONS: Array<{
  value: Exclude<UsageRangePreset, "custom">;
  label: string;
}> = [
  { value: "today", label: "今天" },
  { value: "7d", label: "7 天" },
  { value: "30d", label: "30 天" },
  { value: "90d", label: "90 天" },
  { value: "1y", label: "1 年" },
  { value: "all", label: "全部" },
];

const SCOPE_OPTIONS = [
  { value: "all", label: "日志 + ZeroFlow" },
  { value: "zeroflow", label: "仅 ZeroFlow" },
];

function msToDateInputValue(ms: number): string {
  const d = new Date(ms);
  const pad = (n: number) => (n < 10 ? `0${n}` : String(n));
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

function dateInputToBounds(startStr: string, endStr: string): UsageCustomDateRange | null {
  const parseLocal = (str: string, endOfDay: boolean): number | null => {
    const parts = str.split("-").map(Number);
    if (parts.length !== 3 || parts.some((n) => !Number.isFinite(n))) return null;
    const [y, m, d] = parts;
    const dt = endOfDay
      ? new Date(y, m - 1, d, 23, 59, 59, 999)
      : new Date(y, m - 1, d, 0, 0, 0, 0);
    const ms = dt.getTime();
    return Number.isFinite(ms) ? ms : null;
  };
  const fromMs = parseLocal(startStr, false);
  const toMs = parseLocal(endStr, true);
  if (fromMs === null || toMs === null) return null;
  if (fromMs > toMs) return { fromMs: parseLocal(endStr, false)!, toMs: parseLocal(startStr, true)! };
  return { fromMs, toMs };
}

function getProjectShortName(fullPath: string): string {
  const trimmed = fullPath.replace(/[\\/]+$/, "");
  if (!trimmed) return "未归属项目";
  const segments = trimmed.split(/[\\/]/);
  return segments[segments.length - 1] || trimmed;
}

/**
 * 用量页吸顶筛选工具条：
 * - 左：时间范围分段 + 自定义日期区间 Popover；
 * - 中：运行时筛选 + 数据源切换 + 齿轮直达设置弹窗「用量统计」；
 * - 右：生效日期区间 + 同步状态 + 刷新 + 导出（CSV / JSON）；
 * - 下行（激活下钻时出现）：已选过滤条件胶囊与一键清除按钮。
 */
export function UsageToolbar({
  rangePreset,
  customRange,
  onChangeRange,
  runtimeFilter,
  onChangeRuntimeFilter,
  availableRuntimes,
  runtimeConfigs,
  scope,
  onChangeScope,
  rangeText,
  scanning,
  refreshing,
  exporting,
  onRefresh,
  onExport,
  onOpenUsageSettings,
  activeDrilldown,
  onRemoveDrilldownKey,
  onClearAllDrilldowns,
}: UsageToolbarProps) {
  const customBtnRef = useRef<HTMLButtonElement | null>(null);
  const [customOpen, setCustomOpen] = useState(false);

  const defaultEndStr = msToDateInputValue(Date.now());
  const defaultStartStr = msToDateInputValue(Date.now() - 29 * 86_400_000);
  const [draftStart, setDraftStart] = useState(
    customRange ? msToDateInputValue(customRange.fromMs) : defaultStartStr
  );
  const [draftEnd, setDraftEnd] = useState(
    customRange ? msToDateInputValue(customRange.toMs) : defaultEndStr
  );

  const runtimeOptions = useMemo(() => {
    const ids = new Set<string>(availableRuntimes);
    if (runtimeFilter) ids.add(runtimeFilter);
    return [
      { value: "__all__", label: "全部运行时", textLabel: "全部运行时" },
      ...Array.from(ids).map((id) => {
        const display = resolveRuntimeDisplayName(runtimeConfigs, id);
        return {
          value: id,
          label: (
            <RuntimeBrandLabel
              runtimeId={id}
              label={display}
              size={13}
              mono={display === id}
            />
          ),
          textLabel: display !== id ? `${display} (${id})` : id,
        };
      }),
    ];
  }, [availableRuntimes, runtimeFilter, runtimeConfigs]);

  const activeChips = useMemo(() => {
    const list: Array<{
      key: "runtime" | "model" | "project" | "kind";
      prefix: string;
      label: string;
      rawId?: string;
      tooltip?: string;
      mono?: boolean;
    }> = [];
    if (runtimeFilter) {
      const rtName = resolveRuntimeDisplayName(runtimeConfigs, runtimeFilter);
      list.push({
        key: "runtime",
        prefix: "运行时",
        label: rtName,
        rawId: runtimeFilter,
        tooltip: rtName !== runtimeFilter ? `${rtName} (${runtimeFilter})` : runtimeFilter,
        mono: rtName === runtimeFilter,
      });
    }
    if (activeDrilldown.model) {
      const info = resolveModelDisplayInfo(
        runtimeConfigs,
        runtimeFilter,
        activeDrilldown.model
      );
      list.push({
        key: "model",
        prefix: "模型",
        label: info.label,
        rawId: activeDrilldown.model,
        tooltip: info.tooltip,
        mono: !info.isFriendly,
      });
    }
    if (activeDrilldown.projectPath) {
      list.push({
        key: "project",
        prefix: "项目",
        label: getProjectShortName(activeDrilldown.projectPath),
        tooltip: activeDrilldown.projectPath,
      });
    }
    if (activeDrilldown.kind) {
      list.push({
        key: "kind",
        prefix: "类型",
        label: getKindDisplayLabel(activeDrilldown.kind),
      });
    }
    return list;
  }, [runtimeFilter, activeDrilldown, runtimeConfigs]);

  const handleOpenCustomPopover = () => {
    if (!customOpen) {
      setDraftStart(customRange ? msToDateInputValue(customRange.fromMs) : defaultStartStr);
      setDraftEnd(customRange ? msToDateInputValue(customRange.toMs) : defaultEndStr);
    }
    setCustomOpen((prev) => !prev);
  };

  const handleApplyCustom = () => {
    const parsed = dateInputToBounds(draftStart, draftEnd);
    if (!parsed) {
      toast.warn("请选择有效的起止日期");
      return;
    }
    onChangeRange("custom", parsed);
    setCustomOpen(false);
  };

  return (
    <div className="zf-usage-toolbar" role="region" aria-label="用量统计筛选工具条">
      <div className="zf-usage-toolbar-row">
        {/* 左区：时间预设 + 自定义日期 */}
        <div className="zf-usage-toolbar-group">
          <SegmentedControl
            size="sm"
            value={rangePreset === "custom" ? ("" as Exclude<UsageRangePreset, "custom">) : rangePreset}
            options={PRESET_OPTIONS}
            onChange={(next) => onChangeRange(next, null)}
          />

          <button
            ref={customBtnRef}
            type="button"
            className={`zf-usage-custom-date-btn ${
              rangePreset === "custom" || customOpen ? "is-active" : ""
            }`}
            title="自定义日期区间"
            aria-label="自定义日期区间"
            aria-haspopup="dialog"
            aria-expanded={customOpen}
            onClick={handleOpenCustomPopover}
          >
            <CalendarRange size={14} strokeWidth={1.5} />
          </button>

          <Popover
            open={customOpen}
            onOpenChange={setCustomOpen}
            triggerRef={customBtnRef}
            align="start"
            minWidth={268}
            maxWidth={300}
            className="zf-usage-date-popover"
            role="dialog"
            ariaLabel="选择自定义统计日期区间"
          >
            <div className="zf-usage-date-popover-body">
              <div className="zf-usage-date-popover-title">自定义日期区间</div>
              <div className="zf-usage-date-fields">
                <label className="zf-usage-date-field">
                  <span>开始日期</span>
                  <input
                    type="date"
                    className="zf-usage-date-input zf-tabular"
                    value={draftStart}
                    max={defaultEndStr}
                    onChange={(e) => setDraftStart(e.target.value)}
                  />
                </label>
                <label className="zf-usage-date-field">
                  <span>结束日期</span>
                  <input
                    type="date"
                    className="zf-usage-date-input zf-tabular"
                    value={draftEnd}
                    max={defaultEndStr}
                    onChange={(e) => setDraftEnd(e.target.value)}
                  />
                </label>
              </div>
              <div className="zf-usage-date-popover-footer">
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={() => {
                    onChangeRange("30d", null);
                    setCustomOpen(false);
                  }}
                >
                  恢复 30 天
                </Button>
                <Button variant="primary" size="sm" onClick={handleApplyCustom}>
                  应用区间
                </Button>
              </div>
            </div>
          </Popover>
        </div>

        {/* 中区：运行时 + 数据源 + 设置入口 */}
        <div className="zf-usage-toolbar-group">
          <Select
            size="sm"
            variant="quiet"
            value={runtimeFilter ?? "__all__"}
            aria-label="筛选运行时"
            options={runtimeOptions}
            onValueChange={(val) =>
              onChangeRuntimeFilter(val === "__all__" ? null : val)
            }
          />

          <Select
            size="sm"
            variant="quiet"
            value={scope}
            aria-label="选择统计数据源"
            options={SCOPE_OPTIONS}
            onValueChange={(val) => onChangeScope(val as UsageScope)}
          />

          {onOpenUsageSettings && (
            <Button
              variant="ghost"
              size="icon"
              title="用量统计与日志源设置"
              aria-label="用量统计与日志源设置"
              onClick={onOpenUsageSettings}
            >
              <Settings size={14} strokeWidth={1.5} />
            </Button>
          )}
        </div>

        {/* 右区：生效跨度 + 同步状态 + 刷新 + 导出 */}
        <div className="zf-usage-toolbar-group zf-usage-toolbar-right">
          {scanning && (
            <span className="zf-usage-sync-indicator" aria-live="polite">
              正在同步日志…
            </span>
          )}
          <span className="zf-usage-range-text zf-tabular">{rangeText}</span>

          <Button
            variant="ghost"
            size="icon"
            disabled={refreshing}
            title="刷新用量数据"
            aria-label="刷新用量数据"
            onClick={onRefresh}
          >
            <RefreshCw
              size={14}
              strokeWidth={1.5}
              className={refreshing ? "zf-spin" : ""}
            />
          </Button>

          <DropdownMenu
            align="end"
            minWidth={156}
            ariaLabel="导出用量数据"
            trigger={({ ref, toggle, ariaProps }) => (
              <Button
                ref={ref}
                variant="ghost"
                size="icon"
                disabled={exporting}
                title="导出当前筛选结果（CSV / JSON）"
                aria-label="导出当前筛选结果"
                onClick={toggle}
                {...ariaProps}
              >
                <Download size={14} strokeWidth={1.5} />
              </Button>
            )}
            items={[
              {
                id: "export-csv",
                label: "导出 CSV 报表",
                icon: <FileSpreadsheet size={13} strokeWidth={1.5} />,
                disabled: exporting,
                onSelect: () => onExport("csv"),
              },
              {
                id: "export-json",
                label: "导出 JSON 明细",
                icon: <FileJson size={13} strokeWidth={1.5} />,
                disabled: exporting,
                onSelect: () => onExport("json"),
              },
            ]}
          />
        </div>
      </div>

      {/* 下钻过滤条件胶囊行（仅在激活下钻时渲染） */}
      {activeChips.length > 0 && (
        <div className="zf-usage-drilldown-bar" aria-label="已生效的下钻筛选">
          <span className="zf-usage-drilldown-label">已筛选</span>
          <div className="zf-usage-drilldown-chips">
            {activeChips.map((chip) => (
              <span
                key={chip.key}
                className="zf-usage-drilldown-chip"
                title={chip.tooltip}
              >
                <span className="zf-usage-drilldown-prefix">{chip.prefix}</span>
                {chip.key === "runtime" && chip.rawId && (
                  <RuntimeBrandIcon runtimeId={chip.rawId} size={12} />
                )}
                {chip.key === "model" && chip.rawId && (
                  <ModelBrandIcon modelId={chip.rawId} modelName={chip.label} size={12} />
                )}
                <span className={chip.mono ? "zf-mono" : ""}>{chip.label}</span>
                <button
                  type="button"
                  className="zf-usage-drilldown-remove"
                  title={`清除${chip.prefix}筛选`}
                  aria-label={`清除${chip.prefix}筛选`}
                  onClick={() => onRemoveDrilldownKey(chip.key)}
                >
                  <X size={11} strokeWidth={1.5} />
                </button>
              </span>
            ))}
          </div>
          <button
            type="button"
            className="zf-usage-drilldown-clear"
            onClick={onClearAllDrilldowns}
          >
            清除全部
          </button>
        </div>
      )}
    </div>
  );
}
