import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Shield } from "lucide-react";
import { api, isTauriEnv } from "../../api";
import { useI18n } from "../../i18n";
import { getPlatformOS } from "../../platform";
import { useTheme } from "../../theme/ThemeProvider";
import type { IndexedUiSlot } from "../../types";
import { NoticeBanner, toast } from "../ui";
import {
  PLUGIN_UI_CHANNEL,
  buildPluginAssetUrl,
  collectZfCssTokensSnapshot,
  generatePluginSessionNonce,
  isPluginIframeReadyHandshake,
  isSafeExternalHttpUrl,
  parsePluginIframeMessage,
} from "./pluginUiBridge";

export interface PluginIframeHostProps {
  slot: IndexedUiSlot;
  context?: Record<string, unknown>;
  /** 外部刷新递增键：每次变更会重新生成随机 sessionNonce 并重载沙箱 iframe */
  refreshToken?: number;
  minHeight?: number;
}

/**
 * 插件 L2 隔离微前端面板宿主：
 * - 严格使用 `<iframe sandbox="allow-scripts" referrerPolicy="no-referrer" />`（严禁 `allow-same-origin`、`allow-top-navigation`、`allow-popups`、`allow-modals`）；
 * - 经 `zf-plugin://` 协议加载插件受控 `ui/` 静态资源；
 * - 使用每实例随机 `sessionNonce` 建立双向 `postMessage` 桥：宿主实时推送 `--zf-*` 令牌/密度/上下文，插件仅可调用白名单 RPC 且严格绑定当前 `slot.plugin_name` 与 `slot.slot_id`。
 */
export function PluginIframeHost({
  slot,
  context,
  refreshToken = 0,
  minHeight = 280,
}: PluginIframeHostProps) {
  const { resolvedMode, theme, density } = useTheme();
  const { resolvedLocale } = useI18n();
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const [loaded, setLoaded] = useState(false);

  const inTauri = isTauriEnv();
  const isWindows = getPlatformOS() === "windows";
  const assetUrl = useMemo(
    () =>
      slot.entry_rel_path
        ? buildPluginAssetUrl(slot.plugin_slug, slot.entry_rel_path, isWindows)
        : null,
    [slot.plugin_slug, slot.entry_rel_path, isWindows]
  );

  // 每次切换插件插槽、入口资源 URL 或手动重载均生成全新的随机 sessionNonce，防止跨实例消息重放
  const sessionNonce = useMemo(
    () => generatePluginSessionNonce(),
    [slot.plugin_name, slot.slot_id, assetUrl, refreshToken]
  );

  const contextJson = useMemo(() => {
    try {
      return JSON.stringify(context ?? {});
    } catch {
      return "{}";
    }
  }, [context]);

  const contextRef = useRef<Record<string, unknown>>(context ?? {});
  contextRef.current = context ?? {};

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

  const postToIframe = useCallback((payload: Record<string, unknown>) => {
    const win = iframeRef.current?.contentWindow;
    if (!win) return;
    // 沙箱 iframe 无 allow-same-origin，origin 为 opaque "null"，因此 targetOrigin 使用 "*" 并配合 sessionNonce + ev.source 双向校验
    win.postMessage(payload, "*");
  }, []);

  const postInitHandshake = useCallback(() => {
    postToIframe({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:init",
      nonce: sessionNonce,
      pluginName: slot.plugin_name,
      pluginSlug: slot.plugin_slug,
      slotId: slot.slot_id,
      slotKind: slot.kind,
      theme: buildThemePayload(),
      context: contextRef.current,
    });
  }, [
    postToIframe,
    sessionNonce,
    slot.plugin_name,
    slot.plugin_slug,
    slot.slot_id,
    slot.kind,
    buildThemePayload,
  ]);

  // 使用 ref 保存最新握手回调，避免主题/密度/语言变更重建消息监听并打断在途 L2 RPC 回复
  const postInitHandshakeRef = useRef(postInitHandshake);
  postInitHandshakeRef.current = postInitHandshake;

  // 插槽、资源 URL 或刷新令牌变更时重置加载态
  useEffect(() => {
    setLoaded(false);
  }, [slot.plugin_name, slot.slot_id, assetUrl, refreshToken]);

  // 主题、亮/暗模式、紧凑密度或语言切换后，等一帧确保 documentElement.dataset 落盘再采集最新 --zf-* 令牌快照并推送
  useEffect(() => {
    if (!inTauri || !assetUrl || !loaded) return;
    const rafId = window.requestAnimationFrame(() => {
      postToIframe({
        channel: PLUGIN_UI_CHANNEL,
        type: "zf:theme",
        nonce: sessionNonce,
        theme: buildThemePayload(),
      });
    });
    return () => window.cancelAnimationFrame(rafId);
  }, [inTauri, assetUrl, loaded, sessionNonce, buildThemePayload, postToIframe]);

  // 宿主上下文（当前项目、会话、节点等）变更时实时推送给已就绪沙箱面板
  useEffect(() => {
    if (!inTauri || !assetUrl || !loaded) return;
    postToIframe({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:context",
      nonce: sessionNonce,
      context: contextRef.current,
    });
  }, [inTauri, assetUrl, loaded, sessionNonce, contextJson, postToIframe]);

  // 监听来自当前 iframe 实例的白名单 postMessage RPC
  useEffect(() => {
    if (!inTauri || !assetUrl) return;
    let disposed = false;

    const reply = (
      targetWin: MessageEventSource,
      requestId: string,
      outcome: { ok: true; result: unknown } | { ok: false; error: string }
    ) => {
      if (disposed) return;
      const currentWin = iframeRef.current?.contentWindow;
      if (!currentWin || currentWin !== targetWin) return;
      currentWin.postMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:response",
          nonce: sessionNonce,
          requestId,
          ...outcome,
        },
        "*"
      );
    };

    const onMessage = (ev: MessageEvent) => {
      const currentWin = iframeRef.current?.contentWindow;
      if (!currentWin || ev.source !== currentWin) return;

      // 首次握手阶段允许 iframe 在拿到 nonce 前发出 zf:ready 以触发宿主重发 zf:init（含 sessionNonce 与初始主题）
      if (isPluginIframeReadyHandshake(ev.data)) {
        setLoaded(true);
        postInitHandshakeRef.current();
        return;
      }

      const msg = parsePluginIframeMessage(ev.data, sessionNonce);
      if (!msg) return;

      switch (msg.type) {
        case "zf:action":
          void api
            .invokePluginUiAction({
              plugin_name: slot.plugin_name,
              slot_id: slot.slot_id,
              action_id: msg.actionId,
              payload: msg.payload ?? null,
              context: contextRef.current,
            })
            .then((res) => {
              reply(currentWin, msg.requestId, { ok: true, result: res.result });
            })
            .catch((err) => {
              reply(currentWin, msg.requestId, { ok: false, error: String(err) });
            });
          break;

        case "zf:get-config":
          void api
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
              reply(currentWin, msg.requestId, {
                ok: true,
                result: {
                  plugin_name: cfg.plugin_name,
                  values: sanitizedValues,
                  secret_fields_set: cfg.secret_fields_set,
                },
              });
            })
            .catch((err) => {
              reply(currentWin, msg.requestId, { ok: false, error: String(err) });
            });
          break;

        case "zf:open-external":
          if (!isSafeExternalHttpUrl(msg.url)) {
            reply(currentWin, msg.requestId, {
              ok: false,
              error: "仅允许打开 https 或 http 外部链接",
            });
            return;
          }
          void api
            .openExternalUrl(msg.url)
            .then(() => {
              reply(currentWin, msg.requestId, { ok: true, result: true });
            })
            .catch((err) => {
              reply(currentWin, msg.requestId, { ok: false, error: String(err) });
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
      disposed = true;
      window.removeEventListener("message", onMessage);
    };
  }, [inTauri, assetUrl, sessionNonce, slot.plugin_name, slot.slot_id]);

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
        key={`${slot.plugin_name}:${slot.slot_id}:${assetUrl}:${refreshToken}`}
        src={assetUrl}
        title={`${slot.title} (${slot.plugin_name})`}
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        onLoad={() => {
          setLoaded(true);
          postInitHandshake();
        }}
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
