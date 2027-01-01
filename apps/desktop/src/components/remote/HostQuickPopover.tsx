import { useMemo, useRef, useState } from "react";
import {
  ArrowUpCircle,
  ExternalLink,
  Network,
  Plug,
  Plus,
  RefreshCw,
  Server,
  Settings2,
  Square,
  Unplug,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import {
  LOCAL_HOST_ID,
  canUpgradeRemoteHost,
  connectHost,
  disconnectHost,
  isHostProtocolMismatch,
  makeDisconnectedHostStatus,
  reconnectHostNow,
  refreshHostInventory,
  upgradeRemoteHost,
  useHostStore,
} from "../../stores/hostStore";
import type { HostId, HostInfo, HostRecord } from "../../types";
import { Button, Popover, toast } from "../ui";
import {
  HostKindIcon,
  isHostPhaseBusy,
  resolveHostPhaseTone,
} from "./HostScopeBar";

export interface HostQuickPopoverProps {
  /** 侧栏是否处于折叠态。 */
  collapsed?: boolean;
  /** 本机宿主信息（用于本机条目副标题展示）。 */
  localHostInfo?: HostInfo | null;
  /** 打开快捷添加 SSH / 配对码弹窗。 */
  onAddHost: () => void;
  /** 打开设置弹窗并定位至「远程与主机」分区。 */
  onManageHosts: () => void;
}

function formatHostAddr(host: HostRecord): string {
  if (host.kind === "wsl") {
    return `${host.wsl_user ? `${host.wsl_user}@` : ""}${host.wsl_distro ?? host.id}`;
  }
  if (host.kind === "paired") {
    return (
      host.last_reachable_addr ??
      host.pair_url ??
      host.pair_addrs[0] ??
      host.pair_instance_id ??
      host.id
    );
  }
  const port = host.ssh_port && host.ssh_port !== 22 ? `:${host.ssh_port}` : "";
  return `${host.ssh_user ? `${host.ssh_user}@` : ""}${host.ssh_host ?? host.id}${port}`;
}

/**
 * 侧栏底部统一「主机与远程」快捷枢纽：
 * - 单一紧凑入口展示当前在线远端主机数量；
 * - 展开 Portal `<Popover>` 统一列出本机与全部已保存远端主机状态、快捷连接/断开/重连；
 * - 同步汇总所有活跃端口转发规则（支持浏览器打开与一键停止）；
 * - 底部提供「添加主机」与「管理主机与配对」直达入口。
 */
export function HostQuickPopover({
  collapsed = false,
  localHostInfo,
  onAddHost,
  onManageHosts,
}: HostQuickPopoverProps) {
  const { t } = useI18n();
  const { hosts, statuses, activeForwards, loading } = useHostStore();
  const [open, setOpen] = useState(false);
  const [busyHostId, setBusyHostId] = useState<HostId | null>(null);
  const [upgradingHostId, setUpgradingHostId] = useState<HostId | null>(null);
  const [stoppingRuleKey, setStoppingRuleKey] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  const hostNameById = useMemo(() => {
    const map = new Map<HostId, string>();
    map.set(LOCAL_HOST_ID, t("host.local"));
    for (const host of hosts) {
      map.set(host.id, host.name);
    }
    return map;
  }, [hosts]);

  const onlineRemoteCount = useMemo(
    () => hosts.filter((h) => statuses[h.id]?.phase === "connected").length,
    [hosts, statuses]
  );

  const hasRemoteError = useMemo(
    () => hosts.some((h) => statuses[h.id]?.phase === "error"),
    [hosts, statuses]
  );

  const hasRemoteBusy = useMemo(
    () =>
      hosts.some((h) => {
        const phase = statuses[h.id]?.phase;
        return phase ? isHostPhaseBusy(phase) : false;
      }),
    [hosts, statuses]
  );

  const triggerDotTone =
    hosts.length === 0
      ? "neutral"
      : hasRemoteError
        ? "err"
        : onlineRemoteCount > 0
          ? "ok"
          : hasRemoteBusy
            ? "info"
            : "neutral";

  const triggerTooltip =
    hosts.length === 0
      ? "主机与远程（点击添加 SSH / 配对主机）"
      : `主机与远程 · ${onlineRemoteCount}/${hosts.length} 在线${
          activeForwards.length > 0 ? ` · ${activeForwards.length} 个端口转发` : ""
        }`;

  const handleToggleOpen = () => {
    setOpen((prev) => {
      const next = !prev;
      if (next) {
        void refreshHostInventory();
      }
      return next;
    });
  };

  const handleHostConnect = async (host: HostRecord) => {
    const st = statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
    setBusyHostId(host.id);
    try {
      const next =
        st.phase === "error"
          ? await reconnectHostNow(host.id)
          : await connectHost(host.id);
      if (next.phase === "connected") {
        toast.ok(`已连接「${host.name}」`);
      } else {
        toast.warn(next.message || `「${host.name}」暂未就绪`);
      }
    } catch (e) {
      toast.err(`连接「${host.name}」失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const handleHostDisconnect = async (host: HostRecord) => {
    setBusyHostId(host.id);
    try {
      await disconnectHost(host.id);
      toast.info(`已断开「${host.name}」（远端任务继续运行）`);
    } catch (e) {
      toast.err(`断开「${host.name}」失败：${String(e)}`);
    } finally {
      setBusyHostId(null);
    }
  };

  const handleHostUpgrade = async (host: HostRecord) => {
    setBusyHostId(host.id);
    setUpgradingHostId(host.id);
    try {
      const res = await upgradeRemoteHost(host.id, { force: false });
      toast.ok(`已升级「${host.name}」至 ${res.remote_version ?? "最新版本"}`);
    } catch (e) {
      toast.err(`升级「${host.name}」失败：${String(e)}`);
    } finally {
      setUpgradingHostId((prev) => (prev === host.id ? null : prev));
      setBusyHostId((prev) => (prev === host.id ? null : prev));
    }
  };

  const handleStopForward = async (hostId: HostId, ruleId: string) => {
    const key = `${hostId}:${ruleId}`;
    setStoppingRuleKey(key);
    try {
      await api.hosts.stopForward(hostId, ruleId);
      toast.info("已停止端口转发");
    } catch (e) {
      toast.err(`停止端口转发失败：${String(e)}`);
    } finally {
      setStoppingRuleKey(null);
    }
  };

  const handleOpenLocalForward = (localPort: number) => {
    const url = `http://127.0.0.1:${localPort}`;
    void api.openExternalUrl(url).catch((e) => {
      toast.err(`打开浏览器失败：${String(e)}`);
    });
  };

  const localSubtitle = localHostInfo
    ? `${localHostInfo.hostname} · ${localHostInfo.os}/${localHostInfo.arch}`
    : "本地工作台进程";

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        title={triggerTooltip}
        aria-label={triggerTooltip}
        aria-expanded={open}
        aria-haspopup="dialog"
        className={`zf-nav-item zf-host-hub-trigger ${open ? "is-active" : ""}`.trim()}
        onClick={handleToggleOpen}
      >
        <span className="zf-nav-item-main">
          <span className="zf-nav-icon-wrap">
            {hosts.length > 0 ? (
              <Server size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
            ) : (
              <Plug size={16} strokeWidth={1.5} style={{ flexShrink: 0 }} />
            )}
            {collapsed && hosts.length > 0 && (
              <span
                className={`zf-host-hub-trigger-dot is-${triggerDotTone}`}
                aria-hidden="true"
              />
            )}
          </span>
          {!collapsed && <span className="zf-nav-label">{t("nav.hostsAndRemote")}</span>}
        </span>

        {!collapsed && hosts.length > 0 && (
          <span className="zf-host-hub-trigger-meta">
            <span
              className={`zf-host-scope-dot is-${triggerDotTone}`}
              aria-hidden="true"
            />
            <span className="zf-host-hub-trigger-count zf-tabular">
              {onlineRemoteCount}/{hosts.length}
            </span>
          </span>
        )}
      </button>

      <Popover
        open={open}
        onOpenChange={setOpen}
        triggerRef={triggerRef}
        placement="top"
        align="start"
        sideOffset={8}
        minWidth={308}
        maxWidth={368}
        maxHeight={460}
        className="zf-host-hub-popover"
        role="dialog"
        ariaLabel="主机与远程管理"
      >
        <div className="zf-host-hub-head">
          <span className="zf-host-hub-title">{t("nav.hostsAndRemote")}</span>
          <Button
            variant="ghost"
            size="icon"
            title="刷新主机状态"
            aria-label="刷新主机状态"
            disabled={loading}
            onClick={() => void refreshHostInventory()}
          >
            <RefreshCw
              size={13}
              strokeWidth={1.5}
              className={loading ? "zf-spin" : ""}
            />
          </Button>
        </div>

        <div className="zf-host-hub-scroll">
          {/* 本机条目 */}
          <div className="zf-host-hub-section">
            <div className="zf-host-hub-row">
              <div className="zf-host-hub-row-main">
                <span className="zf-host-scope-dot is-ok" aria-hidden="true" />
                <span className="zf-host-hub-row-icon">
                  <HostKindIcon kind="local" size={14} />
                </span>
                <div className="zf-host-hub-row-text">
                  <span className="zf-host-hub-row-name">本机</span>
                  <span className="zf-host-hub-row-sub zf-mono zf-truncate">
                    {localSubtitle}
                  </span>
                </div>
              </div>
              <span className="zf-host-hub-status-label">在线</span>
            </div>

            {hosts.map((host) => {
              const st = statuses[host.id] ?? makeDisconnectedHostStatus(host.id);
              const toneMeta = resolveHostPhaseTone(st.phase);
              const isOnline = st.phase === "connected";
              const isUpgrading = upgradingHostId === host.id;
              const isBusy = busyHostId === host.id || isUpgrading || isHostPhaseBusy(st.phase);
              const showUpgrade = isHostProtocolMismatch(st) && canUpgradeRemoteHost(host, st);
              const subtitle =
                (st.phase === "error" || st.phase === "deploying") && st.message
                  ? st.message
                  : formatHostAddr(host);

              return (
                <div key={host.id} className="zf-host-hub-row">
                  <div className="zf-host-hub-row-main">
                    <span
                      className={`zf-host-scope-dot is-${toneMeta.tone}`}
                      aria-hidden="true"
                    />
                    <span className="zf-host-hub-row-icon">
                      <HostKindIcon kind={host.kind} size={14} />
                    </span>
                    <div className="zf-host-hub-row-text">
                      <span className="zf-host-hub-row-name zf-truncate">
                        {host.name}
                      </span>
                      <span
                        className={`zf-host-hub-row-sub zf-truncate ${
                          st.phase === "error" ? "is-err" : "zf-mono"
                        }`.trim()}
                        title={subtitle}
                      >
                        {subtitle}
                      </span>
                    </div>
                  </div>
                  <div className="zf-host-hub-row-actions">
                    {isOnline ? (
                      <Button
                        variant="ghost"
                        size="icon"
                        title={`断开「${host.name}」`}
                        aria-label={`断开 ${host.name}`}
                        disabled={isBusy}
                        onClick={() => void handleHostDisconnect(host)}
                      >
                        <Unplug size={13} strokeWidth={1.5} />
                      </Button>
                    ) : showUpgrade ? (
                      <Button
                        variant="primary"
                        size="xs"
                        disabled={isBusy}
                        onClick={() => void handleHostUpgrade(host)}
                      >
                        {isUpgrading ? (
                          <RefreshCw size={11} strokeWidth={1.5} className="zf-spin" />
                        ) : (
                          <ArrowUpCircle size={11} strokeWidth={1.5} />
                        )}
                        {isUpgrading ? "升级中…" : "一键升级"}
                      </Button>
                    ) : (
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={isBusy}
                        onClick={() => void handleHostConnect(host)}
                      >
                        {isBusy ? (
                          <RefreshCw size={11} strokeWidth={1.5} className="zf-spin" />
                        ) : (
                          <Plug size={11} strokeWidth={1.5} />
                        )}
                        {isBusy ? "连接中…" : st.phase === "error" ? "重连" : "连接"}
                      </Button>
                    )}
                  </div>
                </div>
              );
            })}

            {hosts.length === 0 && (
              <div className="zf-host-hub-empty">
                尚未添加远端主机。可连接 SSH、WSL 或已配对电脑统一调度。
              </div>
            )}
          </div>

          {/* 活跃端口转发汇总 */}
          {activeForwards.length > 0 && (
            <div className="zf-host-hub-section zf-host-hub-divider">
              <div className="zf-host-hub-section-title">
                <Network size={12} strokeWidth={1.5} />
                <span>活跃端口转发</span>
                <span className="zf-host-hub-section-count zf-tabular">
                  {activeForwards.length}
                </span>
              </div>
              {activeForwards.map((fwd) => {
                const hostName = hostNameById.get(fwd.host_id) ?? fwd.host_id;
                const stopping = stoppingRuleKey === `${fwd.host_id}:${fwd.rule_id}`;
                return (
                  <div key={`${fwd.host_id}:${fwd.rule_id}`} className="zf-host-hub-fwd-row">
                    <div className="zf-host-hub-fwd-main">
                      <span
                        className={`zf-host-scope-dot is-${
                          fwd.status === "active"
                            ? "ok"
                            : fwd.status === "error"
                              ? "err"
                              : "info"
                        }`}
                        aria-hidden="true"
                      />
                      <span className="zf-host-hub-fwd-host zf-truncate" title={hostName}>
                        {hostName}
                      </span>
                      <span className="zf-host-hub-fwd-ports zf-mono zf-tabular">
                        :{fwd.remote_port} → :{fwd.local_port}
                      </span>
                    </div>
                    <div className="zf-host-hub-row-actions">
                      <Button
                        variant="ghost"
                        size="icon"
                        title={`在浏览器中打开 http://127.0.0.1:${fwd.local_port}`}
                        aria-label={`打开本地端口 ${fwd.local_port}`}
                        onClick={() => handleOpenLocalForward(fwd.local_port)}
                      >
                        <ExternalLink size={12} strokeWidth={1.5} />
                      </Button>
                      <Button
                        variant="ghost"
                        size="icon"
                        title="停止端口转发"
                        aria-label={`停止 ${hostName} 端口 ${fwd.remote_port} 转发`}
                        disabled={stopping}
                        onClick={() => void handleStopForward(fwd.host_id, fwd.rule_id)}
                      >
                        <Square size={11} strokeWidth={1.5} />
                      </Button>
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>

        <div className="zf-host-hub-footer">
          <Button
            variant="ghost"
            size="sm"
            onClick={() => {
              setOpen(false);
              onAddHost();
            }}
          >
            <Plus size={13} strokeWidth={1.5} /> 添加主机
          </Button>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              setOpen(false);
              onManageHosts();
            }}
          >
            <Settings2 size={13} strokeWidth={1.5} /> 管理主机与配对
          </Button>
        </div>
      </Popover>
    </>
  );
}
