import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Puzzle, RefreshCw } from "lucide-react";
import { api } from "../../api";
import { LOCAL_HOST_ID, type HostId, type IndexedUiSlot } from "../../types";
import { Badge, Button, NoticeBanner, toast } from "../ui";
import { PluginDeclarativeRenderer } from "./PluginDeclarativeRenderer";
import { PluginIframeHost } from "./PluginIframeHost";
import {
  normalizeDeclarativeUiDocument,
  type NormalizedDeclarativeUiDoc,
} from "./pluginUiBridge";

/** 同一主机与同一插件的多个 L1/状态栏插槽之间共享动作完成通知事件，确保计数与状态同步刷新 */
const PLUGIN_UI_STATE_CHANGED_EVENT = "zf:plugin-ui-state-changed";

function emitPluginUiStateChanged(hostId: HostId, pluginName: string, sourceSlotId: string) {
  if (typeof window === "undefined") return;
  window.dispatchEvent(
    new CustomEvent(PLUGIN_UI_STATE_CHANGED_EVENT, {
      detail: { hostId, pluginName, sourceSlotId },
    })
  );
}

export interface PluginSlotHostProps {
  /** 所属主机 ID（默认 `"local"`，内部所有请求严格走 `api.forHost(hostId)`，绝不静默回退本机） */
  hostId?: HostId;
  slot: IndexedUiSlot;
  context?: Record<string, unknown>;
  /** 是否展示顶部精简来源与刷新工具条（默认 true；外层已有顶栏时可关闭） */
  showHeader?: boolean;
  /** 紧凑模式（用于节点检视器等窄宽度容器） */
  compact?: boolean;
  /** 外部刷新递增键（用于父级顶栏刷新按钮驱动重载） */
  externalRefreshToken?: number;
  className?: string;
}

function extractActionToastMessage(result: unknown): string | null {
  if (typeof result === "string" && result.trim()) {
    return result.trim();
  }
  if (
    result &&
    typeof result === "object" &&
    !Array.isArray(result) &&
    typeof (result as Record<string, unknown>).message === "string"
  ) {
    const msg = ((result as Record<string, unknown>).message as string).trim();
    return msg || null;
  }
  return null;
}

/**
 * 插件 UI 扩展统一宿主容器：
 * - 自动按 `slot.layer` 路由到 L1 原生声明式渲染器或 L2 隔离 iframe 沙箱；
 * - 内置 `reqSeqRef` 请求序号守卫，彻底杜绝切换插件、切换节点或慢链路响应串数据。
 */
export function PluginSlotHost({
  hostId = LOCAL_HOST_ID,
  slot,
  context,
  showHeader = true,
  compact = false,
  externalRefreshToken = 0,
  className = "",
}: PluginSlotHostProps) {
  const targetHostId = hostId.trim();
  const reqSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const currentSlotKey = `${targetHostId}:${slot.plugin_name}:${slot.slot_id}`;
  const activeSlotKeyRef = useRef(currentSlotKey);
  activeSlotKeyRef.current = currentSlotKey;

  const [doc, setDoc] = useState<NormalizedDeclarativeUiDoc | null>(null);
  const [loading, setLoading] = useState<boolean>(slot.layer === "declarative");
  const [error, setError] = useState<string | null>(null);
  const [busyActionId, setBusyActionId] = useState<string | null>(null);
  const [iframeRefreshToken, setIframeRefreshToken] = useState(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      reqSeqRef.current += 1;
    };
  }, []);

  // 切换主机或插件插槽时立即清空旧文档、错误态与动作忙碌态，杜绝跨机/跨插槽旧数据残留
  useEffect(() => {
    reqSeqRef.current += 1;
    setDoc(null);
    setError(null);
    setBusyActionId(null);
  }, [targetHostId, slot.plugin_name, slot.slot_id]);

  const contextJson = useMemo(() => {
    try {
      return JSON.stringify(context ?? {});
    } catch {
      return "{}";
    }
  }, [context]);

  const contextRef = useRef<Record<string, unknown>>(context ?? {});
  contextRef.current = context ?? {};

  const loadDeclarative = useCallback(async () => {
    if (slot.layer !== "declarative") return;
    const seq = ++reqSeqRef.current;
    const expectedSlotKey = `${targetHostId}:${slot.plugin_name}:${slot.slot_id}`;
    setLoading(true);
    setError(null);
    try {
      const raw = await api.forHost(targetHostId).renderPluginDeclarativeUi({
        plugin_name: slot.plugin_name,
        slot_id: slot.slot_id,
        context: contextRef.current,
      });
      if (
        !mountedRef.current ||
        seq !== reqSeqRef.current ||
        activeSlotKeyRef.current !== expectedSlotKey
      ) {
        return;
      }
      const normalized = normalizeDeclarativeUiDocument(raw);
      if (!normalized) {
        setDoc(null);
        setError("插件返回的声明式 UI 文档结构无效");
      } else {
        setDoc(normalized);
      }
    } catch (e) {
      if (
        !mountedRef.current ||
        seq !== reqSeqRef.current ||
        activeSlotKeyRef.current !== expectedSlotKey
      ) {
        return;
      }
      setError(String(e));
    } finally {
      if (
        mountedRef.current &&
        seq === reqSeqRef.current &&
        activeSlotKeyRef.current === expectedSlotKey
      ) {
        setLoading(false);
      }
    }
  }, [targetHostId, slot.layer, slot.plugin_name, slot.slot_id]);

  useEffect(() => {
    if (slot.layer === "declarative") {
      void loadDeclarative();
      return () => {
        reqSeqRef.current += 1;
      };
    }
    // 切换到 L2 时推进序号以失效尚未返回的旧 L1 请求
    reqSeqRef.current += 1;
    setLoading(false);
    setError(null);
    return () => {
      reqSeqRef.current += 1;
    };
  }, [
    targetHostId,
    slot.layer,
    slot.plugin_name,
    slot.slot_id,
    contextJson,
    externalRefreshToken,
    loadDeclarative,
  ]);

  useEffect(() => {
    if (slot.layer !== "declarative" || typeof window === "undefined") return;
    const onStateChanged = (event: Event) => {
      const detail = (
        event as CustomEvent<{ hostId?: string; pluginName?: string; sourceSlotId?: string }>
      ).detail;
      if (
        detail?.hostId === targetHostId &&
        detail?.pluginName === slot.plugin_name &&
        detail?.sourceSlotId !== slot.slot_id
      ) {
        void loadDeclarative();
      }
    };
    window.addEventListener(PLUGIN_UI_STATE_CHANGED_EVENT, onStateChanged);
    return () => window.removeEventListener(PLUGIN_UI_STATE_CHANGED_EVENT, onStateChanged);
  }, [targetHostId, slot.layer, slot.plugin_name, slot.slot_id, loadDeclarative]);

  const handleRefresh = useCallback(() => {
    if (slot.layer === "iframe") {
      setIframeRefreshToken((prev) => prev + 1);
    } else {
      void loadDeclarative();
    }
  }, [slot.layer, loadDeclarative]);

  const handleAction = useCallback(
    async (actionId: string, payload?: unknown) => {
      if (busyActionId) return;
      const actionSlotKey = activeSlotKeyRef.current;
      const actionHostId = targetHostId;
      const actionPluginName = slot.plugin_name;
      const actionSlotId = slot.slot_id;
      setBusyActionId(actionId);
      try {
        const res = await api.forHost(actionHostId).invokePluginUiAction({
          plugin_name: actionPluginName,
          slot_id: actionSlotId,
          action_id: actionId,
          payload: payload ?? null,
          context: contextRef.current,
        });
        // 仅当组件仍挂载且当前聚焦的仍是发起动作时的同一主机与插槽，才提示并刷新视图，杜绝跨机/跨插槽写串
        if (!mountedRef.current || activeSlotKeyRef.current !== actionSlotKey) {
          return;
        }
        const msg = extractActionToastMessage(res.result);
        if (msg) {
          toast.ok(msg);
        }
        await loadDeclarative();
        emitPluginUiStateChanged(actionHostId, actionPluginName, actionSlotId);
      } catch (e) {
        if (!mountedRef.current || activeSlotKeyRef.current !== actionSlotKey) {
          return;
        }
        toast.err(`执行插件动作失败：${String(e)}`);
      } finally {
        if (mountedRef.current && activeSlotKeyRef.current === actionSlotKey) {
          setBusyActionId(null);
        }
      }
    },
    [busyActionId, targetHostId, slot.plugin_name, slot.slot_id, loadDeclarative]
  );

  return (
    <div
      className={className}
      style={{
        display: "flex",
        flexDirection: "column",
        gap: compact ? 8 : 12,
        flex: slot.layer === "iframe" ? 1 : undefined,
        minHeight: 0,
        minWidth: 0,
        height: slot.layer === "iframe" ? "100%" : undefined,
        overflowY: slot.layer === "declarative" ? "auto" : "hidden",
        overscrollBehavior: "contain",
        padding: compact ? 0 : "var(--zf-card-pad)",
      }}
    >
      {showHeader && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            flexShrink: 0,
            paddingBottom: 8,
            borderBottom: "1px solid var(--zf-border-subtle)",
          }}
        >
          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: 8,
              minWidth: 0,
              overflow: "hidden",
            }}
          >
            <Puzzle
              size={14}
              strokeWidth={1.5}
              style={{ color: "var(--zf-text-muted)", flexShrink: 0 }}
            />
            <span
              className="zf-truncate"
              title={slot.title}
              style={{
                fontSize: "var(--zf-text-sm)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              {slot.title}
            </span>
            <Badge variant="neutral" mono>
              {slot.plugin_name}
            </Badge>
            <Badge variant={slot.layer === "iframe" ? "info" : "neutral"}>
              {slot.layer === "iframe" ? "L2 沙箱" : "L1 声明式"}
            </Badge>
          </div>
          <Button
            variant="ghost"
            size="icon"
            disabled={loading || Boolean(busyActionId)}
            title="刷新插件面板"
            aria-label="刷新插件面板"
            onClick={handleRefresh}
          >
            <RefreshCw
              size={13}
              strokeWidth={1.5}
              className={loading ? "zf-spin" : ""}
            />
          </Button>
        </div>
      )}

      {slot.layer === "iframe" ? (
        <PluginIframeHost
          hostId={targetHostId}
          slot={slot}
          context={context}
          refreshToken={iframeRefreshToken + externalRefreshToken}
          minHeight={compact ? 220 : 320}
        />
      ) : error ? (
        <NoticeBanner
          tone="err"
          icon={<AlertTriangle size={14} strokeWidth={1.5} />}
          action={
            <Button
              variant="secondary"
              size="xs"
              disabled={loading}
              onClick={() => void loadDeclarative()}
            >
              重试
            </Button>
          }
        >
          {error}
        </NoticeBanner>
      ) : loading && !doc ? (
        <div
          style={{
            padding: 12,
            fontSize: "var(--zf-text-xs)",
            color: "var(--zf-text-muted)",
          }}
        >
          正在加载插件面板…
        </div>
      ) : doc ? (
        <PluginDeclarativeRenderer
          doc={doc}
          busyActionId={busyActionId}
          onAction={handleAction}
          compact={compact}
        />
      ) : null}
    </div>
  );
}

export interface PluginStatusBarItemProps {
  /** 所属主机 ID（默认 `"local"`，内部所有请求严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  slot: IndexedUiSlot;
  context?: Record<string, unknown>;
  refreshKey?: number;
}

/**
 * 侧边栏底部紧凑 L1 声明式状态指标条：
 * - 仅用于 `kind === "statusbar-item" && layer === "declarative"`；
 * - 支持点击触发声明的 `action_id` 并自动刷新状态值。
 */
export function PluginStatusBarItem({
  hostId = LOCAL_HOST_ID,
  slot,
  context,
  refreshKey = 0,
}: PluginStatusBarItemProps) {
  const targetHostId = hostId.trim();
  const reqSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const currentSlotKey = `${targetHostId}:${slot.plugin_name}:${slot.slot_id}`;
  const activeSlotKeyRef = useRef(currentSlotKey);
  activeSlotKeyRef.current = currentSlotKey;

  const [doc, setDoc] = useState<NormalizedDeclarativeUiDoc | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      reqSeqRef.current += 1;
    };
  }, []);

  useEffect(() => {
    reqSeqRef.current += 1;
    setDoc(null);
    setBusy(false);
  }, [targetHostId, slot.plugin_name, slot.slot_id]);

  const contextJson = useMemo(() => {
    try {
      return JSON.stringify(context ?? {});
    } catch {
      return "{}";
    }
  }, [context]);

  const contextRef = useRef<Record<string, unknown>>(context ?? {});
  contextRef.current = context ?? {};

  const loadStatus = useCallback(async () => {
    const seq = ++reqSeqRef.current;
    const expectedSlotKey = `${targetHostId}:${slot.plugin_name}:${slot.slot_id}`;
    try {
      const raw = await api.forHost(targetHostId).renderPluginDeclarativeUi({
        plugin_name: slot.plugin_name,
        slot_id: slot.slot_id,
        context: contextRef.current,
      });
      if (
        !mountedRef.current ||
        seq !== reqSeqRef.current ||
        activeSlotKeyRef.current !== expectedSlotKey
      ) {
        return;
      }
      setDoc(normalizeDeclarativeUiDocument(raw));
    } catch {
      if (
        mountedRef.current &&
        seq === reqSeqRef.current &&
        activeSlotKeyRef.current === expectedSlotKey
      ) {
        setDoc(null);
      }
    }
  }, [targetHostId, slot.plugin_name, slot.slot_id]);

  useEffect(() => {
    void loadStatus();
    return () => {
      reqSeqRef.current += 1;
    };
  }, [loadStatus, contextJson, refreshKey]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onStateChanged = (event: Event) => {
      const detail = (
        event as CustomEvent<{ hostId?: string; pluginName?: string; sourceSlotId?: string }>
      ).detail;
      if (
        detail?.hostId === targetHostId &&
        detail?.pluginName === slot.plugin_name &&
        detail?.sourceSlotId !== slot.slot_id
      ) {
        void loadStatus();
      }
    };
    window.addEventListener(PLUGIN_UI_STATE_CHANGED_EVENT, onStateChanged);
    return () => window.removeEventListener(PLUGIN_UI_STATE_CHANGED_EVENT, onStateChanged);
  }, [targetHostId, slot.plugin_name, slot.slot_id, loadStatus]);

  const item = doc?.statusItem;
  const label = item?.label ?? doc?.title ?? slot.title;
  const value = item?.value ?? doc?.badge?.text;
  const tone = item?.tone ?? doc?.badge?.tone ?? "neutral";
  const actionId = item?.action_id;
  const tooltip = item?.tooltip ?? `${slot.title} (${slot.plugin_name})`;

  const handleClick = async () => {
    if (!actionId || busy) return;
    const actionSlotKey = activeSlotKeyRef.current;
    const actionHostId = targetHostId;
    const actionPluginName = slot.plugin_name;
    const actionSlotId = slot.slot_id;
    setBusy(true);
    try {
      const res = await api.forHost(actionHostId).invokePluginUiAction({
        plugin_name: actionPluginName,
        slot_id: actionSlotId,
        action_id: actionId,
        payload: item?.payload ?? null,
        context: contextRef.current,
      });
      if (!mountedRef.current || activeSlotKeyRef.current !== actionSlotKey) {
        return;
      }
      const msg = extractActionToastMessage(res.result);
      if (msg) {
        toast.ok(msg);
      }
      await loadStatus();
      emitPluginUiStateChanged(actionHostId, actionPluginName, actionSlotId);
    } catch (e) {
      if (!mountedRef.current || activeSlotKeyRef.current !== actionSlotKey) {
        return;
      }
      toast.err(`执行插件状态栏动作失败：${String(e)}`);
    } finally {
      if (mountedRef.current && activeSlotKeyRef.current === actionSlotKey) {
        setBusy(false);
      }
    }
  };

  if (actionId) {
    return (
      <button
        type="button"
        className="zf-nav-item"
        disabled={busy}
        title={tooltip}
        aria-label={tooltip}
        onClick={() => void handleClick()}
        style={{
          height: 28,
          padding: "0 8px",
          fontSize: "var(--zf-text-xs)",
          touchAction: "manipulation",
        }}
      >
        <span className="zf-nav-item-main" style={{ gap: 8 }}>
          <Puzzle size={13} strokeWidth={1.5} style={{ flexShrink: 0 }} />
          <span className="zf-nav-label">{label}</span>
        </span>
        {(busy || value) && (
          <Badge variant={tone}>
            <span className="zf-tabular">{busy ? "同步中…" : value}</span>
          </Badge>
        )}
      </button>
    );
  }

  return (
    <div
      title={tooltip}
      style={{
        height: 28,
        padding: "0 8px",
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: 8,
        fontSize: "var(--zf-text-xs)",
        color: "var(--zf-text-muted)",
      }}
    >
      <span className="zf-nav-item-main" style={{ gap: 8 }}>
        <Puzzle size={13} strokeWidth={1.5} style={{ flexShrink: 0 }} />
        <span className="zf-nav-label">{label}</span>
      </span>
      {value && (
        <Badge variant={tone}>
          <span className="zf-tabular">{value}</span>
        </Badge>
      )}
    </div>
  );
}
