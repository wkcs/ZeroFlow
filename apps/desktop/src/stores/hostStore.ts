/**
 * 全局多机主机状态外部存储（基于 React 19 `useSyncExternalStore`）。
 *
 * 职责：
 * - 单实例幂等订阅 Tauri 统一事件 `zeroflow://host-event`（带代际校验防 StrictMode 竞态重复监听）；
 * - 维护全局主机列表、实时连接状态、可升级标记、各主机 `runtimeConfigs` 缓存、活跃端口转发与断线横幅折叠态；
 * - 提供 `subscribeHostEvent(event, handler)` 统一事件分发总线，避免业务组件各自重复挂载底层监听；
 * - 严禁将离线或未知远端 `hostId` 静默回退至 `"local"`。
 */

import { useSyncExternalStore } from "react";
import { api, subscribeHostEventEnvelope } from "../api";
import {
  HOST_ERROR_CODES,
  LOCAL_HOST_ID,
  type ActiveForward,
  type HostEventEnvelope,
  type HostId,
  type HostInventory,
  type HostRecord,
  type HostStatusSnapshot,
  type RemoteUpgradeResult,
  type RuntimeView,
  type SshConfigHost,
  type WslDistroInfo,
} from "../types";

export { LOCAL_HOST_ID };

export interface HostStoreSnapshot {
  hosts: HostRecord[];
  statuses: Record<HostId, HostStatusSnapshot>;
  sshConfigHosts: SshConfigHost[];
  wslDistros: WslDistroInfo[];
  wslSupported: boolean;
  localRemoteBinsDir: string;
  activeForwards: ActiveForward[];
  runtimeConfigsByHost: Record<HostId, RuntimeView[]>;
  connectionBannerDismissed: Record<HostId, boolean>;
  loaded: boolean;
  loading: boolean;
  error: string | null;
}

const EMPTY_RUNTIMES: RuntimeView[] = Object.freeze([]) as unknown as RuntimeView[];

const INITIAL_SNAPSHOT: HostStoreSnapshot = Object.freeze({
  hosts: Object.freeze([]) as unknown as HostRecord[],
  statuses: Object.freeze({}) as Record<HostId, HostStatusSnapshot>,
  sshConfigHosts: Object.freeze([]) as unknown as SshConfigHost[],
  wslDistros: Object.freeze([]) as unknown as WslDistroInfo[],
  wslSupported: false,
  localRemoteBinsDir: "",
  activeForwards: Object.freeze([]) as unknown as ActiveForward[],
  runtimeConfigsByHost: Object.freeze({}) as Record<HostId, RuntimeView[]>,
  connectionBannerDismissed: Object.freeze({}) as Record<HostId, boolean>,
  loaded: false,
  loading: false,
  error: null,
});

type StoreListener = () => void;
type HostEventHandler = (envelope: HostEventEnvelope<unknown>) => void;

let snapshot: HostStoreSnapshot = INITIAL_SNAPSHOT;
const storeListeners = new Set<StoreListener>();
const eventHandlersByName = new Map<string, Set<HostEventHandler>>();

let unlistenHostEvent: (() => void) | null = null;
let listenerStarting = false;
let listenerReadyPromise: Promise<void> | null = null;
let listenerGeneration = 0;
let pendingInventoryRefresh: Promise<HostInventory | null> | null = null;
const pendingRuntimeRefreshes = new Map<HostId, Promise<RuntimeView[]>>();

function notifyStore(): void {
  for (const listener of storeListeners) {
    listener();
  }
}

function setSnapshot(updater: (prev: HostStoreSnapshot) => HostStoreSnapshot): void {
  const next = updater(snapshot);
  if (next === snapshot) return;
  snapshot = next;
  notifyStore();
}

/** 构造指定主机的默认离线状态快照（未知远端绝不伪造已连接）。 */
export function makeDisconnectedHostStatus(hostId: HostId): HostStatusSnapshot {
  return {
    host_id: hostId,
    phase: "disconnected",
    message: "未连接",
    error_code: null,
    recoverable: true,
    attempt: 0,
    next_retry_ms: null,
    detected_os: null,
    detected_arch: null,
    checked_paths: [],
    expected_local_binary_path: null,
    remote_binary_used: null,
    remote_has_cargo: false,
    remote_has_curl: false,
    can_auto_install_rust: false,
    upgrade_available: false,
    remote_protocol: null,
    remote_version: null,
    host_info: null,
    daemon_status: null,
    logs: [],
    updated_at: null,
  };
}

function isHostStatusSnapshot(payload: unknown): payload is HostStatusSnapshot {
  return (
    typeof payload === "object" &&
    payload !== null &&
    "phase" in payload &&
    typeof (payload as HostStatusSnapshot).phase === "string"
  );
}

function isActiveForwardArray(payload: unknown): payload is ActiveForward[] {
  return (
    Array.isArray(payload) &&
    payload.every(
      (item) =>
        typeof item === "object" &&
        item !== null &&
        typeof (item as ActiveForward).rule_id === "string" &&
        typeof (item as ActiveForward).remote_port === "number"
    )
  );
}

function dispatchToEventSubscribers(envelope: HostEventEnvelope<unknown>): void {
  const targets: HostEventHandler[] = [];
  const exact = eventHandlersByName.get(envelope.event);
  if (exact) {
    for (const fn of exact) targets.push(fn);
  }
  const wildcard = eventHandlersByName.get("*");
  if (wildcard) {
    for (const fn of wildcard) targets.push(fn);
  }
  for (const handler of targets) {
    try {
      handler(envelope);
    } catch (err) {
      console.error(`[HostStore] 事件处理器异常 (${envelope.event}):`, err);
    }
  }
}

/**
 * 归约并分发单条 `zeroflow://host-event` 事件信封（同时供底层监听与单元测试直接驱动）。
 */
export function handleHostEventEnvelope(envelope: HostEventEnvelope<unknown>): void {
  if (!envelope || typeof envelope.event !== "string") return;

  if (envelope.event === "zeroflow://host-status" && isHostStatusSnapshot(envelope.payload)) {
    const nextStatus: HostStatusSnapshot = {
      ...envelope.payload,
      host_id: envelope.payload.host_id || envelope.host_id,
    };
    const hostId = nextStatus.host_id;
    const prevStatus = snapshot.statuses[hostId];
    const becameConnected =
      nextStatus.phase === "connected" && prevStatus?.phase !== "connected";

    setSnapshot((prev) => {
      const nextDismissed =
        becameConnected && prev.connectionBannerDismissed[hostId]
          ? { ...prev.connectionBannerDismissed, [hostId]: false }
          : prev.connectionBannerDismissed;
      return {
        ...prev,
        statuses: {
          ...prev.statuses,
          [hostId]: nextStatus,
        },
        connectionBannerDismissed: nextDismissed,
      };
    });

    // 主机刚完成建连或重连恢复时，自动同步该主机的运行时列表与活跃端口转发
    if (becameConnected && hostId !== LOCAL_HOST_ID) {
      void refreshHostRuntimes(hostId).catch(() => {});
      void refreshPortForwards(hostId).catch(() => {});
    }
  } else if (envelope.event === "zeroflow://port-forwards-updated") {
    if (isActiveForwardArray(envelope.payload)) {
      const incoming = envelope.payload;
      setSnapshot((prev) => {
        if (envelope.host_id === "*") {
          return { ...prev, activeForwards: incoming };
        }
        const others = prev.activeForwards.filter((f) => f.host_id !== envelope.host_id);
        return {
          ...prev,
          activeForwards: [...others, ...incoming],
        };
      });
    } else {
      const hostId = envelope.host_id === "*" ? undefined : envelope.host_id;
      void refreshPortForwards(hostId).catch(() => {});
    }
  } else if (envelope.event === "zeroflow://host-sync-needed") {
    void refreshHostInventory();
  }

  dispatchToEventSubscribers(envelope);
}

/**
 * 幂等启动全局单实例 `zeroflow://host-event` 监听器（防御 React StrictMode 双重挂载与竞态卸载泄漏）。
 */
export function ensureHostEventListener(): void {
  if (unlistenHostEvent || listenerStarting) return;
  listenerStarting = true;
  const currentGen = ++listenerGeneration;

  listenerReadyPromise = subscribeHostEventEnvelope((envelope) => {
    handleHostEventEnvelope(envelope);
  })
    .then((unlisten) => {
      // 仅当仍处于同一代际时复位启动标志，防止旧 Promise 干扰新一轮订阅
      if (currentGen !== listenerGeneration) {
        unlisten();
        return;
      }
      listenerStarting = false;
      unlistenHostEvent = unlisten;
      listenerReadyPromise = null;
    })
    .catch((err) => {
      if (currentGen === listenerGeneration) {
        listenerStarting = false;
        listenerReadyPromise = null;
      }
      console.error("[HostStore] 订阅 zeroflow://host-event 失败:", err);
    });
}

/**
 * 等待底层 `zeroflow://host-event` 全局监听真正完成 Tauri 注册（防御冷启动与 StrictMode 时序竞态）。
 */
export function waitForHostEventListenerReady(): Promise<void> {
  ensureHostEventListener();
  if (unlistenHostEvent) return Promise.resolve();
  return listenerReadyPromise ?? Promise.resolve();
}

/** 释放底层单实例 `zeroflow://host-event` 监听器（主要用于应用卸载兜底与单元测试隔离）。 */
export function teardownHostEventListener(): void {
  listenerGeneration += 1;
  listenerStarting = false;
  listenerReadyPromise = null;
  if (unlistenHostEvent) {
    unlistenHostEvent();
    unlistenHostEvent = null;
  }
}

/**
 * 订阅 `zeroflow://host-event` 中指定的子事件（传入 `"*"` 可通配监听全部事件）。
 * 内部自动保障单实例底层订阅并同步返回取消订阅函数。
 */
export function subscribeHostEvent<TPayload = unknown>(
  event: string,
  handler: (envelope: HostEventEnvelope<TPayload>) => void
): () => void {
  ensureHostEventListener();
  let set = eventHandlersByName.get(event);
  if (!set) {
    set = new Set();
    eventHandlersByName.set(event, set);
  }
  const wrapped = handler as HostEventHandler;
  set.add(wrapped);
  return () => {
    const cur = eventHandlersByName.get(event);
    if (!cur) return;
    cur.delete(wrapped);
    if (cur.size === 0) {
      eventHandlersByName.delete(event);
    }
  };
}

/** 订阅 HostStore 快照变更。 */
export function subscribeHostStore(listener: StoreListener): () => void {
  ensureHostEventListener();
  storeListeners.add(listener);
  return () => {
    storeListeners.delete(listener);
  };
}

/** 获取当前 HostStore 稳定快照。 */
export function getHostStoreSnapshot(): HostStoreSnapshot {
  return snapshot;
}

/** 获取指定主机的状态快照（未知主机返回离线快照，绝不回退 `"local"`）。 */
export function getHostStatus(hostId: HostId): HostStatusSnapshot {
  return snapshot.statuses[hostId] ?? makeDisconnectedHostStatus(hostId);
}

/** 获取指定主机的缓存运行时列表（未知主机返回空数组，绝不回退 `"local"`）。 */
export function getHostRuntimes(hostId: HostId): RuntimeView[] {
  return snapshot.runtimeConfigsByHost[hostId] ?? EMPTY_RUNTIMES;
}

/** React Hook：订阅全局多机状态快照。 */
export function useHostStore(): HostStoreSnapshot {
  return useSyncExternalStore(subscribeHostStore, getHostStoreSnapshot, getHostStoreSnapshot);
}

/** 判断 inventory 返回的旧状态是否比本地已收到的实时事件状态更旧（防止慢请求回滚）。 */
function shouldAcceptIncomingStatus(
  prevSt: HostStatusSnapshot | undefined,
  nextSt: HostStatusSnapshot
): boolean {
  if (!prevSt) return true;
  const prevTs = prevSt.updated_at ? Date.parse(prevSt.updated_at) : Number.NaN;
  const nextTs = nextSt.updated_at ? Date.parse(nextSt.updated_at) : Number.NaN;
  if (Number.isFinite(prevTs) && Number.isFinite(nextTs) && nextTs < prevTs) {
    return false;
  }
  return true;
}

/** 刷新完整主机清单、状态快照与当前活跃端口转发（内置并发去重、过期状态防回滚与已删主机裁剪）。 */
export async function refreshHostInventory(): Promise<HostInventory | null> {
  if (pendingInventoryRefresh) {
    return pendingInventoryRefresh;
  }
  setSnapshot((prev) => (prev.loading ? prev : { ...prev, loading: true, error: null }));

  const task = (async () => {
    try {
      const [inv, forwards] = await Promise.all([
        api.hosts.listInventory(),
        api.hosts.listPortForwards().catch(() => null),
      ]);
      setSnapshot((prev) => {
        const validHostIds = new Set<HostId>([LOCAL_HOST_ID]);
        for (const host of inv.hosts) {
          validHostIds.add(host.id);
        }
        for (const st of inv.statuses) {
          validHostIds.add(st.host_id);
        }

        // 仅保留仍有效主机的状态，并比较 updated_at 防止慢返回的 inventory 覆写更新的实时事件
        const statuses: Record<HostId, HostStatusSnapshot> = {};
        for (const [id, st] of Object.entries(prev.statuses)) {
          if (validHostIds.has(id)) {
            statuses[id] = st;
          }
        }
        for (const st of inv.statuses) {
          if (shouldAcceptIncomingStatus(statuses[st.host_id], st)) {
            statuses[st.host_id] = st;
          }
        }
        for (const host of inv.hosts) {
          if (!statuses[host.id]) {
            statuses[host.id] = makeDisconnectedHostStatus(host.id);
          }
        }

        // 裁剪已删除主机的运行时缓存与横幅折叠标记
        const runtimeConfigsByHost: Record<HostId, RuntimeView[]> = {};
        for (const [id, list] of Object.entries(prev.runtimeConfigsByHost)) {
          if (validHostIds.has(id)) {
            runtimeConfigsByHost[id] = list;
          }
        }
        const connectionBannerDismissed: Record<HostId, boolean> = {};
        for (const [id, dismissed] of Object.entries(prev.connectionBannerDismissed)) {
          if (validHostIds.has(id)) {
            connectionBannerDismissed[id] = dismissed;
          }
        }

        return {
          ...prev,
          hosts: inv.hosts,
          statuses,
          sshConfigHosts: inv.ssh_config_hosts,
          wslDistros: inv.wsl_distros,
          wslSupported: inv.wsl_supported,
          localRemoteBinsDir: inv.local_remote_bins_dir,
          activeForwards: forwards !== null ? forwards : prev.activeForwards,
          runtimeConfigsByHost,
          connectionBannerDismissed,
          loaded: true,
          loading: false,
          error: null,
        };
      });
      return inv;
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      setSnapshot((prev) => ({
        ...prev,
        loading: false,
        error: message,
      }));
      return null;
    } finally {
      pendingInventoryRefresh = null;
    }
  })();

  pendingInventoryRefresh = task;
  return task;
}

/** 刷新指定主机的活跃端口转发列表（未传 `hostId` 时刷新全部主机）。 */
export async function refreshPortForwards(hostId?: HostId): Promise<ActiveForward[]> {
  const list = await api.hosts.listPortForwards(hostId ?? null);
  setSnapshot((prev) => {
    if (!hostId) {
      return { ...prev, activeForwards: list };
    }
    const others = prev.activeForwards.filter((f) => f.host_id !== hostId);
    return {
      ...prev,
      activeForwards: [...others, ...list],
    };
  });
  return list;
}

/** 拉取并缓存指定主机的运行时配置列表（严格按 `hostId` 隔离，绝不回退 `"local"`）。 */
export async function refreshHostRuntimes(hostId: HostId): Promise<RuntimeView[]> {
  const trimmed = hostId.trim();
  if (!trimmed) {
    throw new Error("refreshHostRuntimes: hostId 不能为空");
  }
  const existing = pendingRuntimeRefreshes.get(trimmed);
  if (existing) return existing;

  const task = api
    .forHost(trimmed)
    .listRuntimeConfigs()
    .then((list) => {
      setSnapshot((prev) => ({
        ...prev,
        runtimeConfigsByHost: {
          ...prev.runtimeConfigsByHost,
          [trimmed]: list,
        },
      }));
      return list;
    })
    .finally(() => {
      pendingRuntimeRefreshes.delete(trimmed);
    });

  pendingRuntimeRefreshes.set(trimmed, task);
  return task;
}

/** 直接回写指定主机的运行时缓存（供设置页扫描/保存后即时同步，避免冗余 RPC）。 */
export function setHostRuntimesCache(hostId: HostId, list: RuntimeView[]): void {
  const trimmed = hostId.trim();
  if (!trimmed) return;
  setSnapshot((prev) => ({
    ...prev,
    runtimeConfigsByHost: {
      ...prev.runtimeConfigsByHost,
      [trimmed]: list,
    },
  }));
}

/** 发起连接指定远程主机，并在连接就绪后同步刷新运行时缓存与端口转发。 */
export async function connectHost(hostId: HostId): Promise<HostStatusSnapshot> {
  const status = await api.hosts.connect(hostId);
  setSnapshot((prev) => ({
    ...prev,
    statuses: {
      ...prev.statuses,
      [hostId]: status,
    },
    connectionBannerDismissed: {
      ...prev.connectionBannerDismissed,
      [hostId]: false,
    },
  }));
  if (status.phase === "connected") {
    void refreshHostRuntimes(hostId).catch(() => {});
    void refreshPortForwards(hostId).catch(() => {});
  }
  return status;
}

/** 断开指定远程主机的本地连接通道（绝不影响远端 `zf daemon` 常驻运行）。 */
export async function disconnectHost(hostId: HostId): Promise<HostStatusSnapshot> {
  const status = await api.hosts.disconnect(hostId);
  setSnapshot((prev) => ({
    ...prev,
    statuses: {
      ...prev.statuses,
      [hostId]: status,
    },
    activeForwards: prev.activeForwards.filter((f) => f.host_id !== hostId),
  }));
  return status;
}

/** 立即触发指定远程主机重连并重置断线提示横幅折叠状态。 */
export async function reconnectHostNow(hostId: HostId): Promise<HostStatusSnapshot> {
  const status = await api.hosts.reconnectNow(hostId);
  setSnapshot((prev) => ({
    ...prev,
    statuses: {
      ...prev.statuses,
      [hostId]: status,
    },
    connectionBannerDismissed: {
      ...prev.connectionBannerDismissed,
      [hostId]: false,
    },
  }));
  if (status.phase === "connected") {
    void refreshHostRuntimes(hostId).catch(() => {});
    void refreshPortForwards(hostId).catch(() => {});
  }
  return status;
}

/** 判断主机连接状态是否因协议主版本不兼容（`PROTOCOL_MISMATCH`）被拦截。 */
export function isHostProtocolMismatch(
  status: Pick<HostStatusSnapshot, "phase" | "error_code"> | null | undefined
): boolean {
  return Boolean(
    status &&
      status.phase === "error" &&
      status.error_code === HOST_ERROR_CODES.PROTOCOL_MISMATCH
  );
}

/**
 * 判断远程主机当前是否应展示「一键升级」入口：
 * - 仅 SSH / WSL 主机支持经由控制端原子升级（配对电脑需在被控端本机更新）；
 * - 覆盖「在线且存在新版」与「旧版协议不兼容被拦截（PROTOCOL_MISMATCH）」两种场景。
 */
export function canUpgradeRemoteHost(
  host: Pick<HostRecord, "kind"> | null | undefined,
  status:
    | Pick<HostStatusSnapshot, "phase" | "error_code" | "upgrade_available">
    | null
    | undefined
): boolean {
  if (!host || !status) return false;
  if (host.kind !== "ssh" && host.kind !== "wsl") return false;
  if (isHostProtocolMismatch(status)) return true;
  return status.phase === "connected" && Boolean(status.upgrade_available);
}

/** 判断远端升级/运维错误是否为运行中工作流二次确认哨兵（`CONFIRM_ACTIVE_FLOWS`）。 */
export function isConfirmActiveFlowsError(err: unknown): boolean {
  const msg = err instanceof Error ? err.message : String(err);
  return msg.includes(HOST_ERROR_CODES.CONFIRM_ACTIVE_FLOWS);
}

/** 对远程 SSH / WSL 主机执行原子升级，并在升级完成后刷新主机清单、运行时与端口转发。 */
export async function upgradeRemoteHost(
  hostId: HostId,
  opts?: { localBin?: string | null; force?: boolean }
): Promise<RemoteUpgradeResult> {
  const res = await api.hosts.upgradeRemote(hostId, opts);
  await refreshHostInventory();
  const next = getHostStatus(hostId);
  if (next.phase === "connected") {
    void refreshHostRuntimes(hostId).catch(() => {});
    void refreshPortForwards(hostId).catch(() => {});
  }
  return res;
}

/** 设置某台主机的断线提醒横幅是否暂时关闭。 */
export function dismissConnectionBanner(hostId: HostId, dismissed = true): void {
  setSnapshot((prev) => {
    if (Boolean(prev.connectionBannerDismissed[hostId]) === dismissed) return prev;
    return {
      ...prev,
      connectionBannerDismissed: {
        ...prev.connectionBannerDismissed,
        [hostId]: dismissed,
      },
    };
  });
}

/** 仅供单元测试使用：彻底重置 HostStore 状态、监听器与并发缓存。 */
export function resetHostStoreForTests(): void {
  teardownHostEventListener();
  snapshot = INITIAL_SNAPSHOT;
  storeListeners.clear();
  eventHandlersByName.clear();
  pendingInventoryRefresh = null;
  pendingRuntimeRefreshes.clear();
}
