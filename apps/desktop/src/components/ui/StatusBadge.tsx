import { Badge, type BadgeVariant } from "./Badge";

const STATUS_MAP: Record<
  string,
  { label: string; variant: BadgeVariant; dot?: boolean; pulse?: boolean; spin?: boolean }
> = {
  pending: { label: "待启动", variant: "neutral", dot: true },
  ready: { label: "就绪", variant: "info", dot: true },
  running: { label: "运行中", variant: "info", spin: true },
  waiting_approval: { label: "待审批", variant: "warn", dot: true, pulse: true },
  reworking: { label: "返工中", variant: "warn", dot: true },
  paused: { label: "已暂停", variant: "neutral", dot: true },
  completed: { label: "已完成", variant: "ok", dot: true },
  failed: { label: "失败", variant: "err", dot: true },
  cancelled: { label: "已取消", variant: "neutral" },
  archived: { label: "已归档", variant: "neutral" },
  resolved: { label: "已处理", variant: "ok", dot: true },
  open: { label: "待解决", variant: "warn", dot: true },
};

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
