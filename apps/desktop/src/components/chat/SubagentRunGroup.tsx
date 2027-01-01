/**
 * 内联原生 Subagent 折叠组与独立叶子计时器 `SubagentElapsed`。
 *
 * 设计约束：
 * - `SubagentElapsed` 独立管理 `setInterval(1000)`，仅在 `running` / `waiting` 态启动，
 *   避免高频计时器触发父消息列表重渲染；
 * - 单子代理呈安静单行；同轮并发 ≥2 个默认折叠为单行汇总，展开后支持单点停止与打开详情抽屉；
 * - 严格复用 tokens.css 语义令牌区分 6 种状态：running / waiting / parked / completed / failed / stopped。
 */

import { memo, useEffect, useMemo, useState } from "react";
import { ChevronDown, ChevronRight, Square } from "lucide-react";
import { useI18n } from "../../i18n";
import type { RuntimeView, SubagentRunRecord, SubagentStatus } from "../../types";
import { resolveRuntimeDisplayName } from "../../utils/runtimeDisplay";
import type { WorkEntryItem } from "./chatTypes";

export interface SubagentDisplayItem {
  subagent_id: string;
  title: string;
  role_label?: string | null;
  runtime_id?: string | null;
  model_id?: string | null;
  reasoning_effort?: string | null;
  status: SubagentStatus | string;
  current_action?: string | null;
  summary?: string | null;
  error?: string | null;
  tool_calls_count?: number;
  input_tokens?: number;
  output_tokens?: number;
  started_at?: string | null;
  finished_at?: string | null;
}

const KNOWN_STATUSES: readonly SubagentStatus[] = [
  "running",
  "waiting",
  "parked",
  "completed",
  "failed",
  "stopped",
];

/** 归一化子代理状态至已知 6 态枚举，未知值安全回退为 `stopped`。 */
export function normalizeSubagentStatus(raw: string): SubagentStatus {
  return (KNOWN_STATUSES as readonly string[]).includes(raw)
    ? (raw as SubagentStatus)
    : "stopped";
}

/** 判断子代理是否处于活跃运行/等待审批态。 */
export function isSubagentActive(status: string): boolean {
  return status === "running" || status === "waiting";
}

/** 将 `SubagentRunRecord` 转为渲染视图模型。 */
export function subagentRecordToDisplay(run: SubagentRunRecord): SubagentDisplayItem {
  return {
    subagent_id: run.subagent_id,
    title: run.title || run.subagent_id,
    role_label: run.role_label,
    runtime_id: run.runtime_id,
    model_id: run.model_id,
    reasoning_effort: run.reasoning_effort,
    status: run.status,
    current_action: run.current_action,
    summary: run.summary,
    error: run.error,
    tool_calls_count: run.tool_calls_count,
    input_tokens: run.input_tokens,
    output_tokens: run.output_tokens,
    started_at: run.started_at,
    finished_at: run.finished_at,
  };
}

/** 将历史 `work_entries` 的 `subagent` 条目与实时记录合并，实时态优先覆盖陈旧快照。 */
export function mergeSubagentWorkEntry(
  entry: Extract<WorkEntryItem, { kind: "subagent" }>,
  liveMap?: Record<string, SubagentRunRecord>
): SubagentDisplayItem {
  const live = liveMap?.[entry.subagent_id];
  if (live) return subagentRecordToDisplay(live);
  return {
    subagent_id: entry.subagent_id,
    title: entry.title || entry.subagent_id,
    role_label: entry.role_label ?? null,
    model_id: entry.model_id ?? null,
    status: normalizeSubagentStatus(entry.status),
    tool_calls_count: entry.tool_calls_count ?? 0,
  };
}

/** 格式化子代理耗时为紧凑等宽文本（如 `42s`、`2m 15s`）。 */
export function formatSubagentElapsed(ms: number): string {
  if (!Number.isFinite(ms) || ms < 0) return "0s";
  const totalSec = Math.floor(ms / 1000);
  if (totalSec < 60) return `${totalSec}s`;
  const mins = Math.floor(totalSec / 60);
  const secs = totalSec % 60;
  if (mins < 60) return secs === 0 ? `${mins}m` : `${mins}m ${secs}s`;
  const hours = Math.floor(mins / 60);
  const remMins = mins % 60;
  return remMins === 0 ? `${hours}h` : `${hours}h ${remMins}m`;
}

/** 独立叶子计时器组件：仅自身每秒更新，绝不触发父列表重绘。 */
export const SubagentElapsed = memo(function SubagentElapsed({
  startedAt,
  finishedAt,
  status,
  className = "",
}: {
  startedAt?: string | null;
  finishedAt?: string | null;
  status: string;
  className?: string;
}) {
  const active = isSubagentActive(status);
  const startMs = startedAt ? Date.parse(startedAt) : Number.NaN;
  const parsedStartMs = Number.isFinite(startMs) ? startMs : null;
  const [nowMs, setNowMs] = useState<number>(() => Date.now());

  useEffect(() => {
    if (!active || parsedStartMs == null) return;
    setNowMs(Date.now());
    const timer = window.setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [active, parsedStartMs]);

  if (parsedStartMs == null) return null;

  const endMs = !active && finishedAt ? Date.parse(finishedAt) : nowMs;
  if (!Number.isFinite(endMs)) return null;

  const elapsed = formatSubagentElapsed(Math.max(0, endMs - parsedStartMs));
  return (
    <span className={`zf-subagent-elapsed zf-tabular ${className}`.trim()}>
      {elapsed}
    </span>
  );
});

/** 根据同组子代理状态推导汇总圆点优先级。 */
function deriveAggregateStatus(runs: SubagentDisplayItem[]): SubagentStatus {
  const statuses = runs.map((r) => normalizeSubagentStatus(r.status));
  if (statuses.includes("waiting")) return "waiting";
  if (statuses.includes("running")) return "running";
  if (statuses.includes("failed")) return "failed";
  if (statuses.includes("parked")) return "parked";
  if (statuses.includes("completed")) return "completed";
  return "stopped";
}

/** 计算同组子代理的最早开始与最晚结束时间，用于折叠汇总行耗时。 */
function deriveAggregateTimes(runs: SubagentDisplayItem[]): {
  startedAt: string | null;
  finishedAt: string | null;
  status: SubagentStatus;
} {
  let minStart = Number.POSITIVE_INFINITY;
  let minStartIso: string | null = null;
  let maxEnd = Number.NEGATIVE_INFINITY;
  let maxEndIso: string | null = null;
  let anyActive = false;

  for (const r of runs) {
    if (isSubagentActive(r.status)) anyActive = true;
    if (r.started_at) {
      const t = Date.parse(r.started_at);
      if (Number.isFinite(t) && t < minStart) {
        minStart = t;
        minStartIso = r.started_at;
      }
    }
    if (r.finished_at) {
      const t = Date.parse(r.finished_at);
      if (Number.isFinite(t) && t > maxEnd) {
        maxEnd = t;
        maxEndIso = r.finished_at;
      }
    }
  }

  return {
    startedAt: minStartIso,
    finishedAt: anyActive ? null : maxEndIso,
    status: deriveAggregateStatus(runs),
  };
}

function SubagentStatusDot({ status }: { status: SubagentStatus }) {
  return (
    <span
      className={`zf-subagent-dot is-${status}`}
      aria-hidden="true"
    />
  );
}

function formatModelTag(
  item: SubagentDisplayItem,
  runtimeConfigs?: RuntimeView[]
): string {
  if (item.model_id) {
    const rt = item.runtime_id
      ? runtimeConfigs?.find((r) => r.runtime_id === item.runtime_id)
      : undefined;
    const hit = rt?.scan?.models.find((m) => m.id === item.model_id);
    if (hit?.display_name) return hit.display_name;
    return item.model_id;
  }
  if (item.runtime_id && runtimeConfigs?.length) {
    return resolveRuntimeDisplayName(runtimeConfigs, item.runtime_id);
  }
  return "";
}

function SubagentSingleRow({
  item,
  runtimeConfigs,
  onInspect,
  onStop,
  nested = false,
}: {
  item: SubagentDisplayItem;
  runtimeConfigs?: RuntimeView[];
  onInspect?: (subagentId: string) => void;
  onStop?: (subagentId: string) => Promise<void> | void;
  nested?: boolean;
}) {
  const { t } = useI18n();
  const [stopping, setStopping] = useState(false);
  const status = normalizeSubagentStatus(item.status);
  const canStop = isSubagentActive(status) && Boolean(onStop);
  const statusLabel = t(`subagent.status.${status}`);
  const modelTag = formatModelTag(item, runtimeConfigs);
  const actionText =
    item.current_action?.trim() ||
    (status === "failed" ? item.error?.trim() : "") ||
    (status === "completed" ? item.summary?.trim() : "") ||
    "";

  const handleStop = async () => {
    if (!onStop || stopping) return;
    setStopping(true);
    try {
      await onStop(item.subagent_id);
    } finally {
      setStopping(false);
    }
  };

  return (
    <div className={`zf-subagent-row-wrap ${nested ? "is-nested" : ""}`.trim()}>
      <button
        type="button"
        className={`zf-subagent-row is-${status}`.trim()}
        onClick={() => onInspect?.(item.subagent_id)}
        disabled={!onInspect}
      >
        <SubagentStatusDot status={status} />
        <span className="zf-subagent-title" title={item.title}>
          {item.title}
        </span>
        {item.role_label && (
          <span className="zf-subagent-tag">{item.role_label}</span>
        )}
        {modelTag && (
          <span className="zf-subagent-model" title={modelTag}>
            {modelTag}
          </span>
        )}
        <span className={`zf-subagent-status-pill is-${status}`}>
          {statusLabel}
        </span>
        <SubagentElapsed
          startedAt={item.started_at}
          finishedAt={item.finished_at}
          status={status}
        />
        {actionText && (
          <span className="zf-subagent-action" title={actionText}>
            {actionText}
          </span>
        )}
        {onInspect && (
          <ChevronRight
            size={13}
            strokeWidth={1.5}
            className="zf-subagent-chevron"
            aria-hidden="true"
          />
        )}
      </button>

      {canStop && (
        <button
          type="button"
          className="zf-subagent-stop-btn"
          disabled={stopping}
          onClick={() => void handleStop()}
          title={stopping ? t("subagent.stopping") : t("subagent.stop")}
          aria-label={stopping ? t("subagent.stopping") : t("subagent.stop")}
        >
          <Square size={10} strokeWidth={1.5} fill="currentColor" aria-hidden="true" />
        </button>
      )}
    </div>
  );
}

export interface SubagentRunGroupProps {
  runs: SubagentDisplayItem[];
  runtimeConfigs?: RuntimeView[];
  defaultExpanded?: boolean;
  onInspect?: (subagentId: string) => void;
  onStop?: (subagentId: string) => Promise<void> | void;
  onBeforeToggle?: (triggerEl: HTMLElement | null) => void;
}

/**
 * 内联原生子代理折叠组：
 * - 单子代理直接显示安静紧凑单行；
 * - 并发 ≥2 个子代理默认折叠为单行汇总，点击展开全部成员行。
 */
export const SubagentRunGroup = memo(function SubagentRunGroup({
  runs,
  runtimeConfigs,
  defaultExpanded = false,
  onInspect,
  onStop,
  onBeforeToggle,
}: SubagentRunGroupProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState(defaultExpanded);

  const aggTimes = useMemo(() => deriveAggregateTimes(runs), [runs]);
  const summaryParts = useMemo(() => {
    const counts: Record<SubagentStatus, number> = {
      running: 0,
      waiting: 0,
      parked: 0,
      completed: 0,
      failed: 0,
      stopped: 0,
    };
    for (const r of runs) {
      counts[normalizeSubagentStatus(r.status)] += 1;
    }
    const parts = [t("subagent.summaryDone", { count: runs.length })];
    for (const st of ["running", "waiting", "parked", "failed", "stopped"] as const) {
      if (counts[st] > 0) {
        parts.push(`${counts[st]} ${t(`subagent.status.${st}`)}`);
      }
    }
    return parts;
  }, [runs, t]);

  if (runs.length === 0) return null;

  if (runs.length === 1) {
    return (
      <div className="zf-subagent-group is-single">
        <SubagentSingleRow
          item={runs[0]}
          runtimeConfigs={runtimeConfigs}
          onInspect={onInspect}
          onStop={onStop}
        />
      </div>
    );
  }

  return (
    <div className={`zf-subagent-group is-multi ${expanded ? "is-expanded" : ""}`.trim()}>
      <button
        type="button"
        className="zf-subagent-summary-row"
        aria-expanded={expanded}
        aria-label={expanded ? t("subagent.collapseGroup") : t("subagent.expandGroup")}
        onClick={(e) => {
          onBeforeToggle?.(e.currentTarget);
          setExpanded((prev) => !prev);
        }}
      >
        <SubagentStatusDot status={aggTimes.status} />
        <span className="zf-subagent-summary-text zf-tabular">
          {summaryParts.join(" · ")}
        </span>
        <SubagentElapsed
          startedAt={aggTimes.startedAt}
          finishedAt={aggTimes.finishedAt}
          status={aggTimes.status}
        />
        <span className="zf-subagent-summary-toggle">
          {expanded ? (
            <ChevronDown size={13} strokeWidth={1.5} aria-hidden="true" />
          ) : (
            <ChevronRight size={13} strokeWidth={1.5} aria-hidden="true" />
          )}
        </span>
      </button>

      {expanded && (
        <div className="zf-subagent-members">
          {runs.map((item) => (
            <SubagentSingleRow
              key={item.subagent_id}
              item={item}
              runtimeConfigs={runtimeConfigs}
              onInspect={onInspect}
              onStop={onStop}
              nested
            />
          ))}
        </div>
      )}
    </div>
  );
});
