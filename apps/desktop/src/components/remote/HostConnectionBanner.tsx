import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowUpCircle,
  ChevronDown,
  ChevronRight,
  RefreshCw,
  Settings2,
  X,
} from "lucide-react";
import {
  LOCAL_HOST_ID,
  canUpgradeRemoteHost,
  dismissConnectionBanner,
  isHostProtocolMismatch,
  makeDisconnectedHostStatus,
  reconnectHostNow,
  upgradeRemoteHost,
  useHostStore,
} from "../../stores/hostStore";
import { HOST_ERROR_CODES, type HostId } from "../../types";
import { Button, toast } from "../ui";
import { isHostPhaseBusy } from "./HostScopeBar";

export interface HostConnectionBannerProps {
  /** 当前查看会话所属主机 ID。 */
  hostId: HostId;
  /** 跳转到设置弹窗「远程与主机」分区重新配对或修改配置。 */
  onOpenRemoteSettings?: () => void;
  className?: string;
}

const UNRECOVERABLE_ERROR_CODES = new Set<string>([
  HOST_ERROR_CODES.TOKEN_REVOKED,
  HOST_ERROR_CODES.SPKI_MISMATCH,
  HOST_ERROR_CODES.AUTH_FAILED,
  HOST_ERROR_CODES.INSTANCE_MISMATCH,
]);

const PHASE_LABELS: Record<string, string> = {
  connecting: "正在连接",
  probing: "正在探测环境",
  deploying: "正在部署服务端",
  attaching: "正在建立通道",
  reconnecting: "连接已中断，正在重连",
  disconnected: "已断开连接",
  error: "连接异常",
};

/**
 * 远端会话顶部非阻塞连接状态横幅：
 * - 绝不遮盖既有对话、终端输出或文件阅读区；
 * - 展示连接阶段、自动退避重连倒计时（`.zf-tabular`）、一键立即重连与最近 50 行连接日志折叠查看；
 * - 遇到 `TOKEN_REVOKED` / `SPKI_MISMATCH` 等不可恢复错误时引导前往「远程与主机」设置重新配对。
 */
export function HostConnectionBanner({
  hostId,
  onOpenRemoteSettings,
  className = "",
}: HostConnectionBannerProps) {
  const { hosts, statuses, connectionBannerDismissed } = useHostStore();
  const [logsExpanded, setLogsExpanded] = useState(false);
  const [reconnecting, setReconnecting] = useState(false);
  const [upgrading, setUpgrading] = useState(false);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [retryAnchorMs, setRetryAnchorMs] = useState(() => Date.now());

  const isRemote = hostId !== LOCAL_HOST_ID;
  const host = useMemo(
    () => (isRemote ? hosts.find((h) => h.id === hostId) ?? null : null),
    [isRemote, hosts, hostId]
  );
  const status = useMemo(
    () =>
      isRemote
        ? statuses[hostId] ?? makeDisconnectedHostStatus(hostId)
        : null,
    [isRemote, statuses, hostId]
  );

  const retryMs = status?.next_retry_ms ?? null;
  const updatedAt = status?.updated_at ?? null;
  const phase = status?.phase ?? "connected";

  // 记录收到带退避时长的新快照时刻，用于平滑递减显示重连倒计时
  useEffect(() => {
    const parsed = updatedAt ? Date.parse(updatedAt) : Number.NaN;
    setRetryAnchorMs(Number.isFinite(parsed) ? parsed : Date.now());
    setNowMs(Date.now());
  }, [hostId, retryMs, updatedAt, phase]);

  // 仅在重连退避阶段每秒刷新一次倒计时计时器
  useEffect(() => {
    if (!isRemote || phase !== "reconnecting" || !retryMs || retryMs <= 0) return;
    const timer = window.setInterval(() => {
      setNowMs(Date.now());
    }, 1000);
    return () => window.clearInterval(timer);
  }, [isRemote, retryMs, phase]);

  // 切换主机时自动收起上一台主机的日志面板
  useEffect(() => {
    setLogsExpanded(false);
  }, [hostId]);

  const recentLogs = useMemo(() => {
    if (!status?.logs || status.logs.length === 0) return [];
    return status.logs.slice(-50);
  }, [status?.logs]);

  if (!isRemote || !status || phase === "connected") {
    return null;
  }

  const isProtocolMismatch = isHostProtocolMismatch(status);
  const canUpgrade = isProtocolMismatch && canUpgradeRemoteHost(host, status);
  const isUnrecoverable = Boolean(
    !status.recoverable ||
      (status.error_code && UNRECOVERABLE_ERROR_CODES.has(status.error_code))
  );
  const isDismissed =
    !isUnrecoverable &&
    phase === "disconnected" &&
    Boolean(connectionBannerDismissed[hostId]);

  if (isDismissed) {
    return null;
  }

  const hostName = host?.name ?? hostId;
  const phaseLabel = PHASE_LABELS[phase] ?? phase;
  const busy = reconnecting || upgrading || isHostPhaseBusy(phase);
  const toneClass =
    phase === "error" || isUnrecoverable
      ? "is-err"
      : phase === "reconnecting"
        ? "is-warn"
        : "is-info";

  let countdownSecs: number | null = null;
  if (retryMs && retryMs > 0 && phase === "reconnecting") {
    const targetMs = retryAnchorMs + retryMs;
    const remain = Math.ceil((targetMs - nowMs) / 1000);
    countdownSecs = remain > 0 ? remain : 0;
  }

  const handleReconnect = async () => {
    setReconnecting(true);
    try {
      const next = await reconnectHostNow(hostId);
      if (next.phase === "connected") {
        toast.ok(`已重新连接「${hostName}」`);
      } else {
        toast.warn(next.message || `「${hostName}」尚未完成重连`);
      }
    } catch (e) {
      toast.err(`重连「${hostName}」失败：${String(e)}`);
    } finally {
      setReconnecting(false);
    }
  };

  const handleUpgrade = async () => {
    setUpgrading(true);
    try {
      const res = await upgradeRemoteHost(hostId, { force: false });
      toast.ok(`已升级「${hostName}」至 ${res.remote_version ?? "最新版本"}`);
    } catch (e) {
      toast.err(`升级「${hostName}」失败：${String(e)}`);
    } finally {
      setUpgrading(false);
    }
  };

  const canDismiss = !isUnrecoverable && phase === "disconnected";

  return (
    <div
      className={`zf-host-conn-banner ${toneClass} ${className}`.trim()}
      role="status"
      aria-live="polite"
    >
      <div className="zf-host-conn-banner-row">
        <div className="zf-host-conn-banner-main">
          {busy ? (
            <RefreshCw
              size={13}
              strokeWidth={1.5}
              className="zf-spin zf-host-conn-banner-icon"
            />
          ) : (
            <AlertTriangle
              size={13}
              strokeWidth={1.5}
              className="zf-host-conn-banner-icon"
            />
          )}
          <span className="zf-host-conn-banner-title">
            {hostName} · {phaseLabel}
          </span>
          {countdownSecs !== null && (
            <span className="zf-host-conn-banner-countdown zf-tabular">
              {countdownSecs > 0 ? `${countdownSecs}s 后自动重试` : "即将重试…"}
            </span>
          )}
          {status.message && status.message !== phaseLabel && (
            <span
              className="zf-host-conn-banner-msg zf-truncate"
              title={status.message}
            >
              {status.message}
            </span>
          )}
          {status.error_code && (
            <span className="zf-host-conn-banner-code zf-mono">
              {status.error_code}
            </span>
          )}
        </div>

        <div className="zf-host-conn-banner-actions">
          {recentLogs.length > 0 && (
            <button
              type="button"
              className="zf-host-conn-banner-log-toggle"
              aria-expanded={logsExpanded}
              onClick={() => setLogsExpanded((prev) => !prev)}
            >
              {logsExpanded ? (
                <ChevronDown size={12} strokeWidth={1.5} />
              ) : (
                <ChevronRight size={12} strokeWidth={1.5} />
              )}
              <span>日志</span>
              <span className="zf-tabular">{recentLogs.length}</span>
            </button>
          )}

          {canUpgrade ? (
            <Button
              variant="primary"
              size="xs"
              disabled={busy}
              onClick={() => void handleUpgrade()}
            >
              {upgrading ? (
                <RefreshCw size={12} strokeWidth={1.5} className="zf-spin" />
              ) : (
                <ArrowUpCircle size={12} strokeWidth={1.5} />
              )}
              {upgrading ? "升级中…" : "一键升级"}
            </Button>
          ) : isUnrecoverable && onOpenRemoteSettings ? (
            <Button
              variant="secondary"
              size="xs"
              onClick={onOpenRemoteSettings}
            >
              <Settings2 size={12} strokeWidth={1.5} />
              {host?.kind === "paired" ? "前往重新配对" : "主机设置"}
            </Button>
          ) : (
            <Button
              variant="secondary"
              size="xs"
              disabled={busy}
              onClick={() => void handleReconnect()}
            >
              <RefreshCw
                size={12}
                strokeWidth={1.5}
                className={reconnecting ? "zf-spin" : ""}
              />
              {reconnecting ? "重连中…" : "立即重连"}
            </Button>
          )}

          {canUpgrade && onOpenRemoteSettings && (
            <Button
              variant="ghost"
              size="icon"
              title="远程与主机设置"
              aria-label="远程与主机设置"
              onClick={onOpenRemoteSettings}
            >
              <Settings2 size={12} strokeWidth={1.5} />
            </Button>
          )}

          {!canUpgrade && isUnrecoverable && onOpenRemoteSettings && (
            <Button
              variant="ghost"
              size="icon"
              title="立即重试连接"
              aria-label="立即重试连接"
              disabled={busy}
              onClick={() => void handleReconnect()}
            >
              <RefreshCw
                size={12}
                strokeWidth={1.5}
                className={reconnecting ? "zf-spin" : ""}
              />
            </Button>
          )}

          {canDismiss && (
            <Button
              variant="ghost"
              size="icon"
              title="暂时收起横幅"
              aria-label="暂时收起连接横幅"
              onClick={() => dismissConnectionBanner(hostId, true)}
            >
              <X size={12} strokeWidth={1.5} />
            </Button>
          )}
        </div>
      </div>

      {logsExpanded && recentLogs.length > 0 && (
        <pre className="zf-host-conn-banner-logs zf-mono">
          {recentLogs.join("\n")}
        </pre>
      )}
    </div>
  );
}
