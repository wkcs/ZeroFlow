import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Shield } from "lucide-react";
import { api, isTauriEnv } from "../../api";
import { useI18n } from "../../i18n";
import { getPlatformOS } from "../../platform";
import { useTheme } from "../../theme/ThemeProvider";
import { LOCAL_HOST_ID, type HostId, type IndexedUiSlot } from "../../types";
import { NoticeBanner, toast } from "../ui";
import {
  buildPluginAssetUrl,
  collectZfCssTokensSnapshot,
  createPluginIframeSession,
  generatePluginSessionNonce,
  isSafeExternalHttpUrl,
} from "./pluginUiBridge";

export interface PluginIframeHostProps {
  /** 所属主机 ID（默认 `"local"`，内部全部资源与 RPC 严格走 `api.forHost(hostId)`，绝不静默回退本机） */
  hostId?: HostId;
  slot: IndexedUiSlot;
  context?: Record<string, unknown>;
  /** 外部刷新递增键：每次变更会重新生成随机 sessionNonce 并重载沙箱 iframe */
  refreshToken?: number;
  minHeight?: number;
}

/**
 * 插件 L2 隔离微前端面板宿主：
 * - 严格使用 `<iframe sandbox="allow-scripts" referrerPolicy="no-referrer" />`（严禁 `allow-same-origin`、`allow-top-navigation`、`allow-popups`、`allow-modals`）；
 * - 经 `zf-plugin://` 协议加载对应目标主机插件受控 `ui/` 静态资源；
 * - 入口凭据只绑定一次 MessagePort 与 `host_id`。宿主经端口推送主题、上下文和响应，上行 RPC 校验来源、实例 nonce 与白名单。
 */
export function PluginIframeHost({
  hostId = LOCAL_HOST_ID,
  slot,
  context,
  refreshToken = 0,
  minHeight = 280,
}: PluginIframeHostProps) {
  const targetHostId = hostId.trim();
  const { resolvedMode, theme, density } = useTheme();
  const { resolvedLocale } = useI18n();
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const sessionRef = useRef<ReturnType<typeof createPluginIframeSession> | null>(null);

  const inTauri = isTauriEnv();
  const isWindows = getPlatformOS() === "windows";
  const assetUrl = useMemo(
    () =>
      slot.entry_rel_path
        ? buildPluginAssetUrl(slot.plugin_slug, slot.entry_rel_path, isWindows)
        : null,
    [slot.plugin_slug, slot.entry_rel_path, isWindows]
  );

  // 每次换主机、换槽或刷新都更换授权，绝不复用旧窗口或上一轮异步登记结果。
  const nonce = useMemo(
    () => (inTauri && assetUrl && targetHostId ? generatePluginSessionNonce() : null),
    [inTauri, targetHostId, slot.plugin_name, slot.slot_id, slot.kind, assetUrl, refreshToken]
  );

  const [registration, setRegistration] = useState<{
    hostId: string;
    nonce: string;
    entry: [id: string, proof: string] | null;
  }>();
  const entry =
    registration?.hostId === targetHostId && registration?.nonce === nonce
      ? registration.entry
      : undefined;

  useEffect(() => {
    if (!nonce || !assetUrl || !targetHostId) return;
    let active = true;
    const pending = api.forHost(targetHostId).preparePluginUiEntry(assetUrl);
    void pending.then(
      (nextEntry) => {
        if (active) setRegistration({ hostId: targetHostId, nonce, entry: nextEntry });
      },
      () => {
        if (active) setRegistration({ hostId: targetHostId, nonce, entry: null });
      }
    );
    return () => {
      active = false;
      // 即使切换发生在 IPC 返回前，未消费的登记仍会撤销。窗口已关闭时由协议超时回收。
      void pending.then(([id]) => api.cancelPluginUiEntry(id)).catch(() => {});
    };
  }, [targetHostId, assetUrl, nonce]);

  const contextJson = useMemo(() => {
    try {
      return JSON.stringify(context ?? {});
    } catch {
      return "{}";
    }
  }, [context]);

  const contextRef = useRef<Record<string, unknown>>(context ?? {});

  const buildThemePayload = useCallback(
    () => ({
      mode: resolvedMode,
      theme,
      density,
      locale: resolvedLocale,
      tokens: collectZfCssTokensSnapshot(),
    }),
    [resolvedMode, theme, density, resolvedLocale]
  );

  const themeRef = useRef(buildThemePayload);
  useLayoutEffect(() => {
    contextRef.current = context ?? {};
    themeRef.current = buildThemePayload;
  }, [context, buildThemePayload]);

  // 等待主题令牌落盘后再推送。回调捕获原会话，避免换槽后把旧主题发给新实例。
  useEffect(() => {
    const session = sessionRef.current;
    if (!session) return;
    const rafId = window.requestAnimationFrame(() => {
      session.post({ type: "zf:theme", theme: buildThemePayload() });
    });
    return () => window.cancelAnimationFrame(rafId);
  }, [entry, buildThemePayload]);

  useEffect(() => {
    sessionRef.current?.post({ type: "zf:context", context: contextRef.current });
  }, [entry, contextJson]);

  // 在浏览器处理入口文档的首条消息前同步注册，主题或上下文更新不重建会话。
  useLayoutEffect(() => {
    const frame = iframeRef.current?.contentWindow;
    if (!entry || !nonce || !frame || !targetHostId) return;
    let active = true;
    const boundHostApi = api.forHost(targetHostId);
    const session = createPluginIframeSession(frame, entry[1], nonce, () => ({
      pluginName: slot.plugin_name,
      pluginSlug: slot.plugin_slug,
      slotId: slot.slot_id,
      slotKind: slot.kind,
      theme: themeRef.current(),
      context: contextRef.current,
    }));
    sessionRef.current = session;

    const reply = (
      requestId: string,
      outcome: { ok: true; result: unknown } | { ok: false; error: string }
    ) => {
      if (!active || sessionRef.current !== session) return;
      session.post({ type: "zf:response", requestId, ...outcome });
    };

    const onMessage = (ev: MessageEvent) => {
      const msg = session.receive(ev);
      if (!msg) return;

      switch (msg.type) {
        case "zf:action":
          void boundHostApi
            .invokePluginUiAction({
              plugin_name: slot.plugin_name,
              slot_id: slot.slot_id,
              action_id: msg.actionId,
              payload: msg.payload ?? null,
              context: contextRef.current,
            })
            .then((res) => {
              reply(msg.requestId, { ok: true, result: res.result });
            })
            .catch((err) => {
              reply(msg.requestId, { ok: false, error: String(err) });
            });
          break;

        case "zf:get-config":
          void boundHostApi
            .getPluginConfig(slot.plugin_name)
            .then((cfg) => {
              // 后端已将密钥字段掩码脱敏，此处再做防御性过滤确保绝不向沙箱透传原始密钥
              const secretSet = new Set(cfg.secret_fields_set ?? []);
              const sanitizedValues: Record<string, unknown> = {};
              for (const [key, val] of Object.entries(cfg.values ?? {})) {
                if (secretSet.has(key)) {
                  sanitizedValues[key] = "********";
                } else {
                  sanitizedValues[key] = val;
                }
              }
              reply(msg.requestId, {
                ok: true,
                result: {
                  plugin_name: cfg.plugin_name,
                  values: sanitizedValues,
                  secret_fields_set: cfg.secret_fields_set,
                },
              });
            })
            .catch((err) => {
              reply(msg.requestId, { ok: false, error: String(err) });
            });
          break;

        case "zf:open-external":
          if (!isSafeExternalHttpUrl(msg.url)) {
            reply(msg.requestId, {
              ok: false,
              error: "仅允许打开 https 或 http 外部链接",
            });
            return;
          }
          void api
            .openExternalUrl(msg.url)
            .then(() => {
              reply(msg.requestId, { ok: true, result: true });
            })
            .catch((err) => {
              reply(msg.requestId, { ok: false, error: String(err) });
            });
          break;

        case "zf:toast":
          if (msg.level === "ok") toast.ok(msg.message);
          else if (msg.level === "warn") toast.warn(msg.message);
          else if (msg.level === "err") toast.err(msg.message);
          else toast.info(msg.message);
          break;
      }
    };

    window.addEventListener("message", onMessage);
    return () => {
      active = false;
      session.close();
      if (sessionRef.current === session) {
        sessionRef.current = null;
      }
      window.removeEventListener("message", onMessage);
    };
  }, [entry, nonce, targetHostId, slot.plugin_name, slot.plugin_slug, slot.slot_id, slot.kind]);

  if (!inTauri) {
    return (
      <NoticeBanner tone="info" icon={<Shield size={14} strokeWidth={1.5} />}>
        当前处于纯浏览器预览模式，L2 隔离沙箱面板需在 Tauri 桌面端经{" "}
        <code className="zf-mono">zf-plugin://</code> 协议安全加载运行。
      </NoticeBanner>
    );
  }

  if (!assetUrl) {
    return (
      <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
        插件 L2 面板入口路径未通过安全校验（必须位于插件 <code className="zf-mono">ui/</code>{" "}
        目录内且不得包含路径穿越）。
      </NoticeBanner>
    );
  }

  if (!targetHostId || !nonce || entry === null) {
    return (
      <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
        {!targetHostId
          ? "无效的目标主机标识，已禁用插件面板加载"
          : !nonce
            ? "Web Crypto 不可用，已禁用插件面板通信"
            : "插件面板授权失败，请刷新后重试"}
      </NoticeBanner>
    );
  }

  if (!entry) return <NoticeBanner tone="info">插件面板加载中…</NoticeBanner>;

  return (
    <div
      style={{
        position: "relative",
        display: "flex",
        flexDirection: "column",
        flex: 1,
        minHeight,
        width: "100%",
        borderRadius: "var(--zf-radius-md)",
        border: "1px solid var(--zf-border-subtle)",
        background: "var(--zf-bg-canvas)",
        overflow: "hidden",
      }}
    >
      <iframe
        ref={iframeRef}
        key={entry[0]}
        src={`${assetUrl}?zf_l2=${entry[0]}`}
        title={`${slot.title} (${slot.plugin_name})`}
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        onLoad={() => sessionRef.current?.load()}
        style={{
          border: 0,
          width: "100%",
          flex: 1,
          minHeight,
          background: "transparent",
          display: "block",
        }}
      />
    </div>
  );
}
