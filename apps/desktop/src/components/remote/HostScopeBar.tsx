import { useEffect, useState } from "react";
import {
  AlertTriangle,
  ArrowUpCircle,
  Copy,
  Laptop,
  Monitor,
  Plug,
  RefreshCw,
  Server,
  Terminal,
  X,
} from "lucide-react";
import { api } from "../../api";
import {
  LOCAL_HOST_ID,
  canUpgradeRemoteHost,
  connectHost,
  isHostProtocolMismatch,
  makeDisconnectedHostStatus,
  reconnectHostNow,
  upgradeRemoteHost,
  useHostStore,
} from "../../stores/hostStore";
import type {
  CopyConfigKind,
  CopyConfigResult,
  HostConnectionPhase,
  HostId,
  HostKind,
} from "../../types";
import { Button, EmptyState, NoticeBanner, toast } from "../ui";

export interface HostScopeBarProps {
  /** 当前选中的配置作用域主机 ID（`"local"` 或已保存远端主机 ID）。 */
  selectedHostId: HostId;
  /** 切换作用域主机回调。 */
  onSelectHost: (hostId: HostId) => void;
  /** 可选：指定从本机复制到目标远端主机的配置类型。 */
  copyConfigKind?: CopyConfigKind;
  /** 可选：复制完成后的回调（通常用于刷新目标主机列表）。 */
  onCopied?: (result: CopyConfigResult) => void;
  className?: string;
}

const COPY_KIND_LABELS: Record<CopyConfigKind, string> = {
  mcp: "MCP 配置",
  skills: "技能配置",
  prompts: "系统提示词覆写",
  plugin_config: "插件配置",
};

/** 将主机连接阶段映射为简洁的语义色调类名与中文标签。 */
export function resolveHostPhaseTone(phase: HostConnectionPhase): {
  tone: "ok" | "info" | "warn" | "err" | "neutral";
  label: string;
} {
  switch (phase) {
    case "connected":
      return { tone: "ok", label: "在线" };
    case "connecting":
    case "probing":
    case "deploying":
    case "attaching":
    case "reconnecting":
      return {
        tone: "info",
        label:
          phase === "deploying"
            ? "部署中…"
            : phase === "reconnecting"
              ? "重连中…"
              : "连接中…",
      };
    case "error":
      return { tone: "err", label: "异常" };
    default:
      return { tone: "neutral", label: "离线" };
  }
}

/** 按主机类型返回统一的线性图标。 */
export function HostKindIcon({
  kind,
  size = 13,
}: {
  kind: HostKind;
  size?: number;
}) {
  switch (kind) {
    case "local":
      return <Laptop size={size} strokeWidth={1.5} />;
    case "wsl":
      return <Terminal size={size} strokeWidth={1.5} />;
    case "paired":
      return <Monitor size={size} strokeWidth={1.5} />;
    default:
      return <Server size={size} strokeWidth={1.5} />;
  }
}

/** 判断主机连接状态是否为正在过渡阶段。 */
export function isHostPhaseBusy(phase: HostConnectionPhase): boolean {
  return (
    phase === "connecting" ||
    phase === "probing" ||
    phase === "deploying" ||
    phase === "attaching" ||
    phase === "reconnecting"
  );
}

/**
 * 页内主机作用域切换栏：
 * - 仅在存在至少一台已添加远端主机时渲染；
 * - 展示「本机」与各远端主机胶囊及语义状态点；
 * - 若选中远端主机被删除，仅在 UI 作用域选择器层安全回退至 `"local"`；
 * - 选中在线远端主机且传入 `copyConfigKind` 时提供「从本机复制到此主机」按钮与敏感字段剥离提醒。
 */
export function HostScopeBar({
  selectedHostId,
  onSelectHost,
  copyConfigKind,
  onCopied,
  className = "",
}: HostScopeBarProps) {
  const { hosts, statuses, loaded } = useHostStore();
  const [copying, setCopying] = useState(false);
  const [connectingId, setConnectingId] = useState<HostId | null>(null);
  const [upgradingId, setUpgradingId] = useState<HostId | null>(null);
  const [copyResult, setCopyResult] = useState<CopyConfigResult | null>(null);

  // 等待首次清单加载完成后再校验作用域，避免误将受控远端 hostId 提前重置为本机
  useEffect(() => {
    if (!loaded) return;
    if (selectedHostId === LOCAL_HOST_ID) return;
    if (hosts.some((h) => h.id === selectedHostId)) return;
    onSelectHost(LOCAL_HOST_ID);
  }, [loaded, hosts, selectedHostId, onSelectHost]);

  // 切换主机时清除上一台主机的复制结果提示
  useEffect(() => {
    setCopyResult(null);
  }, [selectedHostId]);

  if (hosts.length === 0) {
    return null;
  }

  const isRemoteSelected = selectedHostId !== LOCAL_HOST_ID;
  const selectedHost = isRemoteSelected
    ? hosts.find((h) => h.id === selectedHostId) ?? null
    : null;
  const selectedStatus = selectedHost
    ? statuses[selectedHost.id] ?? makeDisconnectedHostStatus(selectedHost.id)
    : null;
  const isRemoteOnline = Boolean(selectedHost && selectedStatus?.phase === "connected");
  const isRemoteBusy = Boolean(selectedStatus && isHostPhaseBusy(selectedStatus.phase));
  const showUpgradeSelected = Boolean(
    selectedHost &&
      selectedStatus &&
      isHostProtocolMismatch(selectedStatus) &&
      canUpgradeRemoteHost(selectedHost, selectedStatus)
  );

  const handleConnectSelected = async () => {
    if (!selectedHost || !selectedStatus) return;
    setConnectingId(selectedHost.id);
    try {
      const next =
        selectedStatus.phase === "error"
          ? await reconnectHostNow(selectedHost.id)
          : await connectHost(selectedHost.id);
      if (next.phase === "connected") {
        toast.ok(`已连接「${selectedHost.name}」`);
      } else {
        toast.warn(next.message || `「${selectedHost.name}」暂未就绪`);
      }
    } catch (e) {
      toast.err(`连接「${selectedHost.name}」失败：${String(e)}`);
    } finally {
      setConnectingId(null);
    }
  };

  const handleUpgradeSelected = async () => {
    if (!selectedHost) return;
    setUpgradingId(selectedHost.id);
    try {
      const res = await upgradeRemoteHost(selectedHost.id, { force: false });
      toast.ok(`已升级「${selectedHost.name}」至 ${res.remote_version ?? "最新版本"}`);
    } catch (e) {
      toast.err(`升级「${selectedHost.name}」失败：${String(e)}`);
    } finally {
      setUpgradingId((prev) => (prev === selectedHost.id ? null : prev));
    }
  };

  const handleCopyFromLocal = async () => {
    if (!copyConfigKind || !selectedHost || !isRemoteOnline) return;
    setCopying(true);
    setCopyResult(null);
    try {
      const result = await api.hosts.copyConfig(
        LOCAL_HOST_ID,
        selectedHost.id,
        copyConfigKind
      );
      setCopyResult(result);
      onCopied?.(result);
      const kindLabel = COPY_KIND_LABELS[copyConfigKind];
      if (result.errors.length > 0) {
        toast.warn(
          `已复制 ${result.copied_count} 项${kindLabel}到「${selectedHost.name}」，另有 ${result.errors.length} 项失败`
        );
      } else {
        toast.ok(`已从本机复制 ${result.copied_count} 项${kindLabel}到「${selectedHost.name}」`);
      }
    } catch (e) {
      toast.err(`从本机复制失败：${String(e)}`);
    } finally {
      setCopying(false);
    }
  };

  const hasCopyNotice = Boolean(
    copyResult &&
      (copyResult.skipped_secrets_notice ||
        copyResult.skipped_secret_fields.length > 0 ||
        copyResult.skipped_items.length > 0 ||
        copyResult.errors.length > 0)
  );

  return (
    <div className={`zf-host-scope-wrap ${className}`.trim()}>
      <div className="zf-host-scope-bar" role="tablist" aria-label="目标主机作用域">
        <div className="zf-host-scope-pills">
          <button
            type="button"
            role="tab"
            aria-selected={selectedHostId === LOCAL_HOST_ID}
            className={`zf-host-scope-pill ${selectedHostId === LOCAL_HOST_ID ? "is-active" : ""}`.trim()}
            onClick={() => onSelectHost(LOCAL_HOST_ID)}
          >
            <span className="zf-host-scope-dot is-ok" aria-hidden="true" />
            <HostKindIcon kind="local" size={13} />
            <span className="zf-host-scope-name">本机</span>
          </button>

          {hosts.map((host) => {
            const st = statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
            const toneMeta = resolveHostPhaseTone(st.phase);
            const active = selectedHostId === host.id;
            const offline = st.phase !== "connected";
            return (
              <button
                key={host.id}
                type="button"
                role="tab"
                aria-selected={active}
                title={`${host.name} · ${toneMeta.label}${st.message ? `（${st.message}）` : ""}`}
                className={`zf-host-scope-pill ${active ? "is-active" : ""} ${
                  offline ? "is-offline" : ""
                }`.trim()}
                onClick={() => onSelectHost(host.id)}
              >
                <span
                  className={`zf-host-scope-dot is-${toneMeta.tone}`}
                  aria-hidden="true"
                />
                <HostKindIcon kind={host.kind} size={13} />
                <span className="zf-host-scope-name">{host.name}</span>
              </button>
            );
          })}
        </div>

        <div className="zf-host-scope-actions">
          {selectedHost && !isRemoteOnline && showUpgradeSelected && (
            <Button
              variant="primary"
              size="sm"
              disabled={isRemoteBusy || upgradingId === selectedHost.id}
              onClick={() => void handleUpgradeSelected()}
            >
              {isRemoteBusy || upgradingId === selectedHost.id ? (
                <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
              ) : (
                <ArrowUpCircle size={13} strokeWidth={1.5} />
              )}
              {upgradingId === selectedHost.id ? "升级中…" : "一键升级"}
            </Button>
          )}
          {selectedHost && !isRemoteOnline && !showUpgradeSelected && (
            <Button
              variant="secondary"
              size="sm"
              disabled={isRemoteBusy || connectingId === selectedHost.id}
              onClick={() => void handleConnectSelected()}
            >
              {isRemoteBusy || connectingId === selectedHost.id ? (
                <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
              ) : (
                <Plug size={13} strokeWidth={1.5} />
              )}
              {isRemoteBusy || connectingId === selectedHost.id
                ? "连接中…"
                : selectedStatus?.phase === "error"
                  ? "重新连接"
                  : "连接"}
            </Button>
          )}
          {copyConfigKind && selectedHost && isRemoteOnline && (
            <Button
              variant="secondary"
              size="sm"
              disabled={copying}
              onClick={() => void handleCopyFromLocal()}
            >
              {copying ? (
                <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
              ) : (
                <Copy size={13} strokeWidth={1.5} />
              )}
              {copying ? "复制中…" : "从本机复制到此主机"}
            </Button>
          )}
        </div>
      </div>

      {hasCopyNotice && copyResult && (
        <NoticeBanner
          tone={
            copyResult.errors.length > 0 ||
            copyResult.skipped_secret_fields.length > 0 ||
            Boolean(copyResult.skipped_secrets_notice)
              ? "warn"
              : "info"
          }
          icon={<AlertTriangle size={14} strokeWidth={1.5} />}
          action={
            <Button
              variant="ghost"
              size="icon"
              title="关闭提示"
              aria-label="关闭复制结果提示"
              onClick={() => setCopyResult(null)}
            >
              <X size={13} strokeWidth={1.5} />
            </Button>
          }
        >
          <div className="zf-host-copy-notice">
            <span>
              已复制 <span className="zf-tabular">{copyResult.copied_count}</span> 项
              {copyConfigKind ? COPY_KIND_LABELS[copyConfigKind] : "配置"}。
            </span>
            {copyResult.skipped_secrets_notice && (
              <span>{copyResult.skipped_secrets_notice}</span>
            )}
            {copyResult.skipped_secret_fields.length > 0 && (
              <span className="zf-mono">
                已剥离字段：{copyResult.skipped_secret_fields.join("、")}
              </span>
            )}
            {copyResult.skipped_items.length > 0 && (
              <span>已跳过：{copyResult.skipped_items.join("、")}</span>
            )}
            {copyResult.errors.length > 0 && (
              <span>失败：{copyResult.errors.join("；")}</span>
            )}
          </div>
        </NoticeBanner>
      )}
    </div>
  );
}

/** 远端主机离线时的统一隔离空态（严禁静默回退展示本机配置）。 */
export function RemoteHostOfflineState({
  hostId,
  resourceLabel,
}: {
  hostId: HostId;
  resourceLabel: string;
}) {
  const { hosts, statuses } = useHostStore();
  const [connecting, setConnecting] = useState(false);
  const [upgrading, setUpgrading] = useState(false);

  const host = hosts.find((h) => h.id === hostId);
  const status = statuses[hostId] ?? makeDisconnectedHostStatus(hostId);
  const busy = connecting || upgrading || isHostPhaseBusy(status.phase);
  const displayName = host?.name ?? hostId;
  const showUpgrade = isHostProtocolMismatch(status) && canUpgradeRemoteHost(host, status);

  const handleConnect = async () => {
    setConnecting(true);
    try {
      const next =
        status.phase === "error"
          ? await reconnectHostNow(hostId)
          : await connectHost(hostId);
      if (next.phase === "connected") {
        toast.ok(`已连接「${displayName}」`);
      } else {
        toast.warn(next.message || `「${displayName}」尚未完成连接`);
      }
    } catch (e) {
      toast.err(`连接「${displayName}」失败：${String(e)}`);
    } finally {
      setConnecting(false);
    }
  };

  const handleUpgrade = async () => {
    setUpgrading(true);
    try {
      const res = await upgradeRemoteHost(hostId, { force: false });
      toast.ok(`已升级「${displayName}」至 ${res.remote_version ?? "最新版本"}`);
    } catch (e) {
      toast.err(`升级「${displayName}」失败：${String(e)}`);
    } finally {
      setUpgrading(false);
    }
  };

  return (
    <EmptyState
      icon={<Server size={18} strokeWidth={1.5} />}
      title={`远端主机「${displayName}」当前${status.phase === "error" ? "连接异常" : "未连接"}`}
      description={`为避免误改本机配置，已隔离显示。连接成功后即可管理该主机的${resourceLabel}。${
        status.message && status.message !== "未连接" ? `（${status.message}）` : ""
      }`}
      action={
        showUpgrade ? (
          <Button
            variant="primary"
            size="sm"
            disabled={busy}
            onClick={() => void handleUpgrade()}
          >
            {busy ? (
              <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
            ) : (
              <ArrowUpCircle size={13} strokeWidth={1.5} />
            )}
            {upgrading ? "升级中…" : "一键升级"}
          </Button>
        ) : (
          <Button
            variant="primary"
            size="sm"
            disabled={busy}
            onClick={() => void handleConnect()}
          >
            {busy ? (
              <RefreshCw size={13} strokeWidth={1.5} className="zf-spin" />
            ) : (
              <Plug size={13} strokeWidth={1.5} />
            )}
            {busy ? "连接中…" : status.phase === "error" ? "重连此主机" : "连接此主机"}
          </Button>
        )
      }
    />
  );
}
