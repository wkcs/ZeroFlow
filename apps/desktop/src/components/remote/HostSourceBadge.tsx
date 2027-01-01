import { AlertTriangle, RefreshCw } from "lucide-react";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../../stores/hostStore";
import type { HostErrorItem, HostId, HostKind, HostRecord } from "../../types";
import { Badge, Button, NoticeBanner } from "../ui";
import { HostKindIcon, resolveHostPhaseTone } from "./HostScopeBar";

/** 根据 `hostId` 解析友好展示名（未知远端返回原始 ID，绝不回退为「本机」）。 */
export function resolveHostDisplayName(hostId: HostId, hosts: HostRecord[]): string {
  if (hostId === LOCAL_HOST_ID) return "本机";
  return hosts.find((h) => h.id === hostId)?.name ?? hostId;
}

/** 根据 `hostId` 解析主机类型图标种类。 */
export function resolveHostKind(hostId: HostId, hosts: HostRecord[]): HostKind {
  if (hostId === LOCAL_HOST_ID) return "local";
  return hosts.find((h) => h.id === hostId)?.kind ?? "ssh";
}

/**
 * 联邦条目来源主机徽标：
 * - 仅在存在至少一台已配置远端主机时展示（单机模式保持极简）；
 * - 若传入 `alwaysShow` 则无论是否单机都显示。
 */
export function HostSourceBadge({
  hostId,
  alwaysShow = false,
}: {
  hostId: HostId;
  alwaysShow?: boolean;
}) {
  const { hosts, statuses } = useHostStore();
  if (!alwaysShow && hosts.length === 0) return null;

  const isLocal = hostId === LOCAL_HOST_ID;
  const label = resolveHostDisplayName(hostId, hosts);
  const kind = resolveHostKind(hostId, hosts);
  const st = isLocal ? null : statuses[hostId] ?? makeDisconnectedHostStatus(hostId);
  const phaseMeta = st ? resolveHostPhaseTone(st.phase) : null;

  return (
    <Badge
      variant={isLocal ? "neutral" : st?.phase === "connected" ? "info" : "warn"}
      title={phaseMeta ? `${label} · ${phaseMeta.label}` : label}
    >
      <HostKindIcon kind={kind} size={11} />
      <span>{label}</span>
    </Badge>
  );
}

/**
 * 联邦聚合单机降级提示条：
 * - 当 `hostErrors` 非空时展示受影响主机名与错误摘要；
 * - 绝不阻断其余在线主机数据的正常展示。
 */
export function FederatedErrorsBanner({
  hostErrors,
  onRetry,
  retrying = false,
}: {
  hostErrors: HostErrorItem[];
  onRetry?: () => void;
  retrying?: boolean;
}) {
  const { hosts } = useHostStore();
  if (hostErrors.length === 0) return null;

  return (
    <NoticeBanner
      tone="warn"
      icon={<AlertTriangle size={14} strokeWidth={1.5} />}
      action={
        onRetry ? (
          <Button
            variant="ghost"
            size="sm"
            disabled={retrying}
            onClick={onRetry}
          >
            <RefreshCw size={12} strokeWidth={1.5} className={retrying ? "zf-spin" : ""} />
            重试
          </Button>
        ) : undefined
      }
    >
      <span>
        部分主机暂不可用（<span className="zf-tabular">{hostErrors.length}</span> 台），其余在线主机数据正常显示：
        {hostErrors
          .map((e) => `${resolveHostDisplayName(e.host_id, hosts)}（${e.error}）`)
          .join("；")}
      </span>
    </NoticeBanner>
  );
}
