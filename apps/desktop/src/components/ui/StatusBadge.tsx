import { Badge, type BadgeVariant } from "./Badge";

const STATUS_MAP: Record<
  string,
  { label: string; variant: BadgeVariant; dot?: boolean; pulse?: boolean; spin?: boolean }
> = {
  pending: { label: "待启动", variant: "neutral", dot: true },
  ready: { label: "就绪", variant: "info", dot: true },
  expanding: { label: "展开中", variant: "dynamic", spin: true },
  waiting_plan_approval: { label: "待确认展开", variant: "warn", dot: true },
  running: { label: "运行中", variant: "info", spin: true },
  waiting_children: { label: "等待子节点", variant: "info", dot: true },
  stalled: { label: "停滞待处理", variant: "warn", dot: true },
  awaiting_advance: { label: "待推进", variant: "neutral", dot: true },
  verifying: { label: "校验中", variant: "info", spin: true },
  waiting_approval: { label: "待审批", variant: "warn", dot: true },
  waiting_for_approval: { label: "待审批", variant: "warn", dot: true },
  waiting_review: { label: "待评审", variant: "warn", dot: true },
  reworking: { label: "返工中", variant: "warn", dot: true },
  interrupted: { label: "已停止", variant: "warn", dot: true },
  blocked: { label: "已阻断", variant: "warn", dot: true },
  paused: { label: "已暂停", variant: "neutral", dot: true },
  completed: { label: "已完成", variant: "ok", dot: true },
  skipped: { label: "已跳过", variant: "neutral" },
  failed: { label: "失败", variant: "err", dot: true },
  cancelled: { label: "已取消", variant: "neutral" },
  archived: { label: "已归档", variant: "neutral" },
  resolved: { label: "已处理", variant: "ok", dot: true },
  open: { label: "待解决", variant: "warn", dot: true },
};

export function resolveNodeDisplayStatus(
  nodeStatus: string,
  nodeKind: string,
  isLiveActive: boolean,
  hasRunningDescendant: boolean,
  latestSessionStatus?: string | null
): string {
  if (nodeKind === "start" || nodeKind === "end") {
    return nodeStatus;
  }
  if (nodeStatus !== "running") {
    return nodeStatus;
  }
  if (isLiveActive || hasRunningDescendant) {
    return "running";
  }
  if (latestSessionStatus === "interrupted" || latestSessionStatus === "cancelled") {
    return "interrupted";
  }
  if (latestSessionStatus === "blocked") {
    return "blocked";
  }
  if (latestSessionStatus === "failed") {
    return "failed";
  }
  if (latestSessionStatus === "waiting_children") {
    return "waiting_children";
  }
  if (latestSessionStatus === "stalled") {
    return "stalled";
  }
  return "awaiting_advance";
}

export function StatusBadge({
  status,
  rawLabel = false,
}: {
  status: string;
  rawLabel?: boolean;
}) {
  const entry = STATUS_MAP[status] ?? { label: status, variant: "neutral" as BadgeVariant };
  return (
    <Badge variant={entry.variant} dot={entry.dot} pulse={entry.pulse} spin={entry.spin}>
      {rawLabel ? status : entry.label}
    </Badge>
  );
}
