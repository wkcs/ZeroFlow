import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowRightLeft,
  ExternalLink,
  Network,
  Plus,
  RefreshCw,
  Square,
} from "lucide-react";
import { api } from "../../api";
import { isImeKeyEvent } from "../../utils/ime";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  refreshPortForwards,
  useHostStore,
} from "../../stores/hostStore";
import type { ActiveForward, HostId, ListeningPort } from "../../types";
import { Badge, Button, Input, Popover, toast } from "../ui";

export interface PortsForwardPopoverProps {
  /** 目标远端主机 ID（为 `"local"` 时不渲染）。 */
  hostId: HostId;
  className?: string;
}

interface MergedPortRow {
  remotePort: number;
  listening: ListeningPort | null;
  forward: ActiveForward | null;
}

/** 严格校验手动输入的远端端口号（只允许 1..=65535 纯整数）。 */
export function validateRemotePortInput(
  raw: string
): { ok: true; port: number } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, error: "请输入远端端口号" };
  }
  if (!/^\d+$/.test(trimmed)) {
    return { ok: false, error: "端口号须为 1–65535 之间的整数" };
  }
  const num = Number(trimmed);
  if (!Number.isInteger(num) || num < 1 || num > 65535) {
    return { ok: false, error: "端口号须为 1–65535 之间的整数" };
  }
  return { ok: true, port: num };
}

/**
 * 远端会话端口转发快捷浮层（借鉴 Orca Ports）：
 * - 仅在 `hostId !== "local"` 时展示在内容浏览器顶栏；
 * - 展开后自动调用 `api.hosts.listPorts(hostId)` 探测远端监听端口并合并活跃转发规则；
 * - 支持一键转发到本地、浏览器打开 `http://127.0.0.1:<localPort>`、停止转发与手动添加端口转发。
 */
export function PortsForwardPopover({ hostId, className = "" }: PortsForwardPopoverProps) {
  const { hosts, statuses, activeForwards } = useHostStore();
  const [open, setOpen] = useState(false);
  const [ports, setPorts] = useState<ListeningPort[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [manualPort, setManualPort] = useState("");
  const [manualError, setManualError] = useState<string | null>(null);
  const [submittingManual, setSubmittingManual] = useState(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const reqSeqRef = useRef(0);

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
  const isOnline = status?.phase === "connected";

  const hostForwards = useMemo(
    () => activeForwards.filter((f) => f.host_id === hostId),
    [activeForwards, hostId]
  );

  // 切换主机时清空上一台主机的探测端口与校验状态，防止串机展示
  useEffect(() => {
    reqSeqRef.current += 1;
    setPorts([]);
    setLoadError(null);
    setManualPort("");
    setManualError(null);
  }, [hostId]);

  const loadPorts = useCallback(async () => {
    if (!isRemote || !isOnline) return;
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setLoadError(null);
    try {
      const [detected] = await Promise.all([
        api.hosts.listPorts(hostId),
        refreshPortForwards(hostId).catch(() => null),
      ]);
      if (seq !== reqSeqRef.current) return;
      setPorts(detected);
    } catch (e) {
      if (seq !== reqSeqRef.current) return;
      setLoadError(String(e));
    } finally {
      if (seq === reqSeqRef.current) {
        setLoading(false);
      }
    }
  }, [hostId, isOnline, isRemote]);

  useEffect(() => {
    if (open && isRemote && isOnline) {
      void loadPorts();
    }
  }, [open, isRemote, isOnline, loadPorts]);

  const mergedRows = useMemo<MergedPortRow[]>(() => {
    const byPort = new Map<number, MergedPortRow>();
    for (const fwd of hostForwards) {
      byPort.set(fwd.remote_port, {
        remotePort: fwd.remote_port,
        listening: null,
        forward: fwd,
      });
    }
    for (const lp of ports) {
      const existing = byPort.get(lp.port);
      if (existing) {
        existing.listening = lp;
      } else {
        byPort.set(lp.port, {
          remotePort: lp.port,
          listening: lp,
          forward: null,
        });
      }
    }
    return Array.from(byPort.values()).sort((a, b) => {
      const fwdDiff = Number(Boolean(b.forward)) - Number(Boolean(a.forward));
      if (fwdDiff !== 0) return fwdDiff;
      return a.remotePort - b.remotePort;
    });
  }, [hostForwards, ports]);

  if (!isRemote) {
    return null;
  }

  const hostName = host?.name ?? hostId;

  const handleForwardPort = async (remotePort: number) => {
    setBusyKey(`fwd:${remotePort}`);
    try {
      const created = await api.hosts.forwardPort(hostId, remotePort);
      await refreshPortForwards(hostId).catch(() => {});
      toast.ok(`已将 ${hostName}:${remotePort} 转发到 127.0.0.1:${created.local_port}`);
    } catch (e) {
      toast.err(`端口转发失败：${String(e)}`);
    } finally {
      setBusyKey(null);
    }
  };

  const handleStopForward = async (fwd: ActiveForward) => {
    setBusyKey(`stop:${fwd.rule_id}`);
    try {
      await api.hosts.stopForward(hostId, fwd.rule_id);
      await refreshPortForwards(hostId).catch(() => {});
      toast.info(`已停止端口 ${fwd.remote_port} 转发`);
    } catch (e) {
      toast.err(`停止转发失败：${String(e)}`);
    } finally {
      setBusyKey(null);
    }
  };

  const handleOpenExternal = (localPort: number) => {
    void api.openExternalUrl(`http://127.0.0.1:${localPort}`).catch((e) => {
      toast.err(`打开浏览器失败：${String(e)}`);
    });
  };

  const handleSubmitManual = async () => {
    const check = validateRemotePortInput(manualPort);
    if (!check.ok) {
      setManualError(check.error);
      return;
    }
    setManualError(null);
    setSubmittingManual(true);
    try {
      const created = await api.hosts.forwardPort(hostId, check.port);
      await refreshPortForwards(hostId).catch(() => {});
      setManualPort("");
      toast.ok(`已将 ${hostName}:${check.port} 转发到 127.0.0.1:${created.local_port}`);
    } catch (e) {
      setManualError(String(e));
    } finally {
      setSubmittingManual(false);
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        title={`远端端口转发 · ${hostName}`}
        aria-label={`远端端口转发（${hostForwards.length} 个活跃）`}
        aria-expanded={open}
        aria-haspopup="dialog"
        className={`zf-ports-trigger ${open ? "is-active" : ""} ${className}`.trim()}
        onClick={() => setOpen((prev) => !prev)}
      >
        <Network size={13} strokeWidth={1.5} />
        <span>端口</span>
        {hostForwards.length > 0 && (
          <span className="zf-ports-trigger-count zf-tabular">
            {hostForwards.length}
          </span>
        )}
      </button>

      <Popover
        open={open}
        onOpenChange={setOpen}
        triggerRef={triggerRef}
        placement="bottom"
        align="end"
        sideOffset={6}
        minWidth={352}
        maxWidth={432}
        maxHeight={420}
        className="zf-ports-popover"
        role="dialog"
        ariaLabel={`${hostName} 端口转发`}
      >
        <div className="zf-ports-head">
          <div className="zf-ports-head-meta">
            <span className="zf-ports-title">远端端口转发</span>
            <span className="zf-ports-host zf-truncate" title={hostName}>
              {hostName}
            </span>
          </div>
          <Button
            variant="ghost"
            size="icon"
            title="刷新监听端口"
            aria-label="刷新监听端口"
            disabled={!isOnline || loading}
            onClick={() => void loadPorts()}
          >
            <RefreshCw
              size={13}
              strokeWidth={1.5}
              className={loading ? "zf-spin" : ""}
            />
          </Button>
        </div>

        <div className="zf-ports-body">
          {!isOnline ? (
            <div className="zf-ports-empty">
              远端主机「{hostName}」当前未连接，重连后可自动探测端口与恢复转发。
            </div>
          ) : loadError ? (
            <div className="zf-ports-error">{loadError}</div>
          ) : loading && mergedRows.length === 0 ? (
            <div className="zf-ports-empty">正在探测监听端口…</div>
          ) : mergedRows.length === 0 ? (
            <div className="zf-ports-empty">
              暂未发现远端监听端口，可在下方手动输入端口号转发。
            </div>
          ) : (
            mergedRows.map((row) => {
              const fwd = row.forward;
              const lp = row.listening;
              const rowLabel =
                lp?.process_name || lp?.command_preview || (fwd ? "手动转发规则" : "监听端口");
              const forwarding = busyKey === `fwd:${row.remotePort}`;
              const stopping = Boolean(fwd && busyKey === `stop:${fwd.rule_id}`);

              return (
                <div key={row.remotePort} className="zf-ports-row">
                  <div className="zf-ports-row-main">
                    <div className="zf-ports-row-top">
                      <span className="zf-ports-num zf-mono zf-tabular">
                        :{row.remotePort}
                      </span>
                      {lp?.protocol_hint && (
                        <Badge variant="neutral" mono>
                          {lp.protocol_hint}
                        </Badge>
                      )}
                      {fwd && (
                        <span className="zf-ports-mapping zf-mono zf-tabular">
                          → 127.0.0.1:{fwd.local_port}
                        </span>
                      )}
                    </div>
                    <span
                      className="zf-ports-desc zf-truncate"
                      title={lp?.command_preview || rowLabel}
                    >
                      {rowLabel}
                    </span>
                  </div>

                  <div className="zf-ports-row-actions">
                    {fwd ? (
                      <>
                        <Button
                          variant="ghost"
                          size="xs"
                          title={`在浏览器中打开 http://127.0.0.1:${fwd.local_port}`}
                          onClick={() => handleOpenExternal(fwd.local_port)}
                        >
                          <ExternalLink size={12} strokeWidth={1.5} /> 打开
                        </Button>
                        <Button
                          variant="ghost"
                          size="icon"
                          title="停止转发"
                          aria-label={`停止远端端口 ${row.remotePort} 转发`}
                          disabled={stopping}
                          onClick={() => void handleStopForward(fwd)}
                        >
                          <Square size={11} strokeWidth={1.5} />
                        </Button>
                      </>
                    ) : (
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={forwarding}
                        onClick={() => void handleForwardPort(row.remotePort)}
                      >
                        <ArrowRightLeft size={11} strokeWidth={1.5} />
                        {forwarding ? "转发中…" : "转发到本地"}
                      </Button>
                    )}
                  </div>
                </div>
              );
            })
          )}
        </div>

        <div className="zf-ports-footer">
          <div className="zf-ports-manual-row">
            <Input
              className="zf-mono zf-tabular"
              placeholder="端口号，如 3000"
              value={manualPort}
              disabled={!isOnline || submittingManual}
              onChange={(e) => {
                setManualPort(e.target.value);
                if (manualError) setManualError(null);
              }}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (e.key === "Enter") {
                  e.preventDefault();
                  void handleSubmitManual();
                }
              }}
            />
            <Button
              variant="primary"
              size="sm"
              disabled={!isOnline || submittingManual}
              onClick={() => void handleSubmitManual()}
            >
              <Plus size={13} strokeWidth={1.5} />
              {submittingManual ? "转发中…" : "转发"}
            </Button>
          </div>
          {manualError && <div className="zf-ports-manual-error">{manualError}</div>}
        </div>
      </Popover>
    </>
  );
}
