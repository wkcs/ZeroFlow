import { useEffect, useMemo, useState } from "react";
import { CheckCircle2, RefreshCw, Send, XCircle } from "lucide-react";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../../stores/hostStore";
import type { HostId, HostKind } from "../../types";
import { Badge, Button, Card, Checkbox, Modal, NoticeBanner } from "../ui";
import { HostKindIcon, resolveHostPhaseTone } from "./HostScopeBar";

export interface PushHostResultMeta {
  /** 可选的非阻断提醒（例如跨机推送时剥离的敏感环境变量/Hook 清单）。 */
  notice?: string;
  /** 若为 true，结果行以警告色调展示提醒。 */
  warning?: boolean;
}

export interface PushAssetModalProps {
  open: boolean;
  onClose: () => void;
  title: string;
  assetLabel: string;
  /** 可选说明文案（例如覆盖同名版本提示、自动脱敏说明）。 */
  description?: string;
  /** 默认排除的主机 ID（例如当前正在查看的本机资产，默认仍允许勾选）。 */
  defaultExcludedHostIds?: HostId[];
  /** 向单台目标主机执行推送，抛出异常即视为该主机失败；可返回脱敏提示。 */
  onPushToHost: (hostId: HostId) => Promise<void | PushHostResultMeta>;
  /** 至少有一台主机推送成功后的回调。 */
  onAnySucceeded?: (succeededHostIds: HostId[]) => void;
}

interface HostPushOutcome {
  hostId: HostId;
  hostName: string;
  ok: boolean;
  error?: string;
  notice?: string;
  warning?: boolean;
}

interface HostOptionRow {
  id: HostId;
  name: string;
  kind: HostKind;
  online: boolean;
  phaseLabel: string;
  phaseTone: "ok" | "info" | "warn" | "err" | "neutral";
}

/**
 * 资产跨机推送弹窗：
 * - 支持在「本机」与全部已添加远端主机间多选在线目标；
 * - 离线主机明确标灰并禁选，绝不静默回退本机；
 * - 并发执行推送并逐机汇报成功 / 失败详情，支持失败主机一键重试。
 */
export function PushAssetModal({
  open,
  onClose,
  title,
  assetLabel,
  description,
  defaultExcludedHostIds = [],
  onPushToHost,
  onAnySucceeded,
}: PushAssetModalProps) {
  const { hosts, statuses } = useHostStore();
  const [selectedIds, setSelectedIds] = useState<HostId[]>([]);
  const [pushing, setPushing] = useState(false);
  const [outcomes, setOutcomes] = useState<HostPushOutcome[] | null>(null);

  const hostRows = useMemo<HostOptionRow[]>(() => {
    const rows: HostOptionRow[] = [
      {
        id: LOCAL_HOST_ID,
        name: "本机",
        kind: "local",
        online: true,
        phaseLabel: "在线",
        phaseTone: "ok",
      },
    ];
    for (const h of hosts) {
      const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
      const toneMeta = resolveHostPhaseTone(st.phase);
      rows.push({
        id: h.id,
        name: h.name,
        kind: h.kind,
        online: st.phase === "connected",
        phaseLabel: toneMeta.label,
        phaseTone: toneMeta.tone,
      });
    }
    return rows;
  }, [hosts, statuses]);

  const onlineSelectableIds = useMemo(
    () => hostRows.filter((r) => r.online).map((r) => r.id),
    [hostRows]
  );

  // 每次打开弹窗时重置选中项与结果汇总，默认预选除排除项外的全部在线远端主机
  useEffect(() => {
    if (!open) return;
    const excluded = new Set(defaultExcludedHostIds);
    const defaultRemoteOnline = hostRows
      .filter((r) => r.online && r.id !== LOCAL_HOST_ID && !excluded.has(r.id))
      .map((r) => r.id);
    setSelectedIds(defaultRemoteOnline);
    setOutcomes(null);
    setPushing(false);
    // 仅在弹窗打开瞬间初始化默认勾选，避免实时状态刷新覆盖用户手动勾选
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const toggleHost = (hostId: HostId, checked: boolean) => {
    setSelectedIds((prev) => {
      if (checked) {
        return prev.includes(hostId) ? prev : [...prev, hostId];
      }
      return prev.filter((id) => id !== hostId);
    });
  };

  const validSelectedIds = useMemo(
    () => selectedIds.filter((id) => onlineSelectableIds.includes(id)),
    [selectedIds, onlineSelectableIds]
  );

  const runPush = async (targets: HostId[]) => {
    if (targets.length === 0) return;
    setPushing(true);
    const nameMap = new Map(hostRows.map((r) => [r.id, r.name]));
    const settled = await Promise.allSettled(
      targets.map(async (hostId) => {
        const meta = await onPushToHost(hostId);
        return { hostId, meta };
      })
    );
    const nextOutcomes: HostPushOutcome[] = settled.map((res, idx) => {
      const hostId = targets[idx];
      const hostName = nameMap.get(hostId) ?? hostId;
      if (res.status === "fulfilled") {
        return {
          hostId,
          hostName,
          ok: true,
          notice: res.value.meta?.notice,
          warning: res.value.meta?.warning,
        };
      }
      return {
        hostId,
        hostName,
        ok: false,
        error: res.reason instanceof Error ? res.reason.message : String(res.reason),
      };
    });
    setOutcomes(nextOutcomes);
    setPushing(false);
    const okIds = nextOutcomes.filter((o) => o.ok).map((o) => o.hostId);
    if (okIds.length > 0) {
      onAnySucceeded?.(okIds);
    }
  };

  const failedHostIds = outcomes?.filter((o) => !o.ok).map((o) => o.hostId) ?? [];
  const allSelected =
    onlineSelectableIds.length > 0 && validSelectedIds.length === onlineSelectableIds.length;

  return (
    <Modal
      open={open}
      onClose={() => {
        if (!pushing) onClose();
      }}
      title={title}
      subtitle={assetLabel}
      size="md"
      footer={
        <>
          <Button variant="ghost" disabled={pushing} onClick={onClose}>
            {outcomes ? "关闭" : "取消"}
          </Button>
          {outcomes && failedHostIds.length > 0 && (
            <Button
              variant="secondary"
              disabled={pushing}
              onClick={() => void runPush(failedHostIds)}
            >
              <RefreshCw size={13} strokeWidth={1.5} className={pushing ? "zf-spin" : ""} />
              重试失败项 (<span className="zf-tabular">{failedHostIds.length}</span>)
            </Button>
          )}
          <Button
            variant="primary"
            disabled={pushing || validSelectedIds.length === 0}
            onClick={() => void runPush(validSelectedIds)}
          >
            {pushing ? (
              <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
            ) : (
              <Send size={13} strokeWidth={1.5} />
            )}
            {pushing
              ? "推送中…"
              : `推送到所选主机 (${validSelectedIds.length})`}
          </Button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        {description && (
          <NoticeBanner tone="neutral">
            <span>{description}</span>
          </NoticeBanner>
        )}

        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
            选择目标主机（离线主机不可选）
          </span>
          <Button
            variant="ghost"
            size="xs"
            disabled={pushing || onlineSelectableIds.length === 0}
            onClick={() => setSelectedIds(allSelected ? [] : [...onlineSelectableIds])}
          >
            {allSelected ? "取消全选" : "全选在线主机"}
          </Button>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          {hostRows.map((row) => {
            const checked = validSelectedIds.includes(row.id);
            return (
              <Card
                key={row.id}
                variant={checked ? "subtle" : "default"}
                padding="xs"
                radius="md"
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  padding: "8px 12px",
                  opacity: row.online ? 1 : 0.6,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                  <Checkbox
                    checked={checked}
                    disabled={pushing || !row.online}
                    onChange={(next) => toggleHost(row.id, next)}
                    label={
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                        <HostKindIcon kind={row.kind} size={13} />
                        <span>{row.name}</span>
                      </span>
                    }
                  />
                </div>
                <Badge variant={row.phaseTone} dot>
                  {row.phaseLabel}
                </Badge>
              </Card>
            );
          })}
        </div>

        {outcomes && (
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              推送结果汇总（成功{" "}
              <span className="zf-tabular">{outcomes.filter((o) => o.ok).length}</span> /{" "}
              <span className="zf-tabular">{outcomes.length}</span>）
            </span>
            {outcomes.map((o) => (
              <Card
                key={o.hostId}
                variant="subtle"
                padding="xs"
                radius="md"
                style={{
                  display: "flex",
                  alignItems: "flex-start",
                  justifyContent: "space-between",
                  gap: 8,
                  padding: "8px 12px",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                  {o.ok ? (
                    <CheckCircle2 size={14} strokeWidth={1.5} style={{ color: "var(--zf-ok-fg)", flexShrink: 0 }} />
                  ) : (
                    <XCircle size={14} strokeWidth={1.5} style={{ color: "var(--zf-err-fg)", flexShrink: 0 }} />
                  )}
                  <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-primary)" }}>
                    {o.hostName}
                  </span>
                </div>
                <span
                  style={{
                    fontSize: "var(--zf-text-2xs)",
                    color: !o.ok
                      ? "var(--zf-err-fg)"
                      : o.warning
                        ? "var(--zf-warn-fg)"
                        : "var(--zf-ok-fg)",
                    textAlign: "right",
                    wordBreak: "break-word",
                  }}
                >
                  {o.ok ? o.notice || "已推送" : o.error || "推送失败"}
                </span>
              </Card>
            ))}
          </div>
        )}
      </div>
    </Modal>
  );
}
