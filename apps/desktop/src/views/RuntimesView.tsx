import { useCallback, useEffect, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Cpu,
  FolderOpen,
  Plus,
  RefreshCw,
  Save,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import {
  HostScopeBar,
  RemoteHostOfflineState,
} from "../components/remote/HostScopeBar";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  ListItem,
  ModelBrandIcon,
  ModelBrandLabel,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  RuntimeBrandIcon,
  Select,
  Switch,
  toast,
} from "../components/ui";
import { useI18n } from "../i18n";
import { formatContextWindowLabel } from "../utils/modelCatalogFold";
import { resolveRuntimeAuthView } from "../utils/runtimeAuthView";
import { formatReasoningEffortLabel } from "../utils/runtimeDisplay";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  refreshHostRuntimes,
  setHostRuntimesCache,
  useHostStore,
} from "../stores/hostStore";
import type {
  HookCapabilities,
  HostId,
  RuntimeCapability,
  RuntimeConfigInput,
  RuntimeView,
} from "../types";

interface Props {
  runtimeConfigs: RuntimeView[];
  onUpdated: (next: RuntimeView[]) => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
  /** 可选：受控作用域主机 ID（缺省时由页内 `HostScopeBar` 自主管理）。 */
  hostId?: HostId;
  /** 可选：受控作用域主机变更回调。 */
  onHostChange?: (hostId: HostId) => void;
}

/** 传输协议展示文案映射 */
const TRANSPORT_LABELS: Record<RuntimeCapability["transport"], string> = {
  "native-stream": "stream-json",
  "app-server": "app-server",
  acp: "ACP",
  "one-shot-cli": "CLI",
  "loopback-http": "loopback-http",
};

/** Skill 挂载方式展示文案映射 */
const SKILL_DELIVERY_LABELS: Record<RuntimeCapability["skill_delivery"], string> = {
  "native-roots": "原生目录",
  "prompt-index-only": "路径索引",
};

/** 4 项原生 Hook 能力展示顺序与标签 */
const HOOK_CAPABILITY_ITEMS: ReadonlyArray<{
  key: keyof HookCapabilities;
  label: string;
}> = [
  { key: "pre_tool_use", label: "PreTool" },
  { key: "session_start", label: "SessionStart" },
  { key: "pre_compact", label: "PreCompact" },
  { key: "post_tool_use", label: "PostTool" },
];

export function RuntimesView({
  runtimeConfigs,
  onUpdated,
  isRemote = false,
  remoteLabel,
  hostId: controlledHostId,
  onHostChange,
}: Props) {
  const { t } = useI18n();
  const { hosts, statuses, runtimeConfigsByHost } = useHostStore();
  const authLabels = {
    ready: t("runtime.authReady"),
    needLogin: t("runtime.authNeedLogin"),
    offline: t("runtime.authOffline"),
    disabled: t("runtime.authDisabled"),
    authUnknown: t("runtime.authUnknown"),
  };
  const [innerHostId, setInnerHostId] = useState<HostId>(LOCAL_HOST_ID);
  const activeHostId = controlledHostId ?? innerHostId;
  const isLocalScope = activeHostId === LOCAL_HOST_ID;
  const activeHost = !isLocalScope ? hosts.find((h) => h.id === activeHostId) ?? null : null;
  const activeHostStatus = !isLocalScope
    ? statuses[activeHostId] ?? makeDisconnectedHostStatus(activeHostId)
    : null;
  const isTargetOffline = Boolean(!isLocalScope && activeHostStatus?.phase !== "connected");
  const isRemoteScope = isRemote || !isLocalScope;
  const effectiveRemoteLabel = !isLocalScope
    ? activeHost?.name ?? activeHostId
    : remoteLabel;

  const [remoteRuntimes, setRemoteRuntimes] = useState<RuntimeView[]>([]);
  const [remoteLoading, setRemoteLoading] = useState(false);
  const hostReqSeqRef = useRef(0);
  const activeHostIdRef = useRef<HostId>(activeHostId);
  activeHostIdRef.current = activeHostId;

  const activeRuntimeConfigs = isLocalScope ? runtimeConfigs : remoteRuntimes;

  const [selectedId, setSelectedId] = useState<string>(
    runtimeConfigs[0]?.runtime_id ?? ""
  );
  const [scanningAll, setScanningAll] = useState(false);
  const [scanningId, setScanningId] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [remoteBinPickerOpen, setRemoteBinPickerOpen] = useState(false);

  const [enabled, setEnabled] = useState(true);
  const [binaryPath, setBinaryPath] = useState("");
  const [defaultModel, setDefaultModel] = useState("");
  const [defaultEffort, setDefaultEffort] = useState("");
  const [extraArgsText, setExtraArgsText] = useState("");
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);

  const handleSelectHost = useCallback(
    (nextHostId: HostId) => {
      if (controlledHostId === undefined) {
        setInnerHostId(nextHostId);
      }
      onHostChange?.(nextHostId);
      setRemoteBinPickerOpen(false);
    },
    [controlledHostId, onHostChange]
  );

  // 更新当前作用域主机运行时列表（本机同步上层回调，远端同步 HostStore 缓存）
  const applyRuntimesUpdate = useCallback(
    (targetHostId: HostId, next: RuntimeView[]) => {
      if (targetHostId === LOCAL_HOST_ID) {
        onUpdated(next);
        return;
      }
      setHostRuntimesCache(targetHostId, next);
      if (activeHostIdRef.current === targetHostId) {
        setRemoteRuntimes(next);
      }
    },
    [onUpdated]
  );

  // 切换至远端主机或主机上线后拉取对应主机的运行时配置（严格防竞态与离线隔离）
  useEffect(() => {
    const seq = ++hostReqSeqRef.current;
    // 切换主机时立刻复位进行中状态，防止旧主机操作锁住新主机控件
    setScanningAll(false);
    setScanningId(null);
    setSaving(false);
    setTogglingId(null);
    if (isLocalScope) {
      setRemoteLoading(false);
      return;
    }
    if (isTargetOffline) {
      setRemoteRuntimes([]);
      setRemoteLoading(false);
      return;
    }
    // 仅回显目标主机自己的缓存，绝不残留上一台主机数据
    setRemoteRuntimes(runtimeConfigsByHost[activeHostId] ?? []);
    setRemoteLoading(true);
    void refreshHostRuntimes(activeHostId)
      .then((list) => {
        if (activeHostIdRef.current !== activeHostId || seq !== hostReqSeqRef.current) return;
        setRemoteRuntimes(list);
      })
      .catch((e) => {
        if (activeHostIdRef.current !== activeHostId || seq !== hostReqSeqRef.current) return;
        toast.err(`读取远端运行时失败：${String(e)}`);
      })
      .finally(() => {
        if (activeHostIdRef.current === activeHostId && seq === hostReqSeqRef.current) {
          setRemoteLoading(false);
        }
      });
  }, [activeHostId, isLocalScope, isTargetOffline]);

  const selected =
    activeRuntimeConfigs.find((r) => r.runtime_id === selectedId) ??
    activeRuntimeConfigs[0] ??
    null;

  useEffect(() => {
    if (!selected) return;
    setSelectedId(selected.runtime_id);
    setEnabled(selected.enabled);
    setBinaryPath(selected.binary_path ?? "");
    setDefaultModel(selected.default_model ?? "");
    setDefaultEffort(selected.default_reasoning_effort ?? "");
    setExtraArgsText(selected.extra_args.join(" "));
    setEnvPairs(Object.entries(selected.env).map(([key, value]) => ({ key, value })));
  }, [
    activeHostId,
    selected?.runtime_id,
    selected?.last_scanned_at,
    selected?.default_model,
    selected?.default_reasoning_effort,
    selected?.binary_path,
    selected?.enabled,
  ]);

  const buildInput = (rescan: boolean, overrideEnabled?: boolean): RuntimeConfigInput | null => {
    if (!selected) return null;
    const env: Record<string, string> = {};
    for (const row of envPairs) {
      const k = row.key.trim();
      if (k) env[k] = row.value;
    }
    const extra_args = extraArgsText
      .split(/\s+/)
      .map((s) => s.trim())
      .filter(Boolean);
    return {
      runtime_id: selected.runtime_id,
      display_name: selected.display_name,
      enabled: overrideEnabled ?? enabled,
      binary_path: binaryPath.trim() || null,
      default_model: defaultModel.trim() || null,
      default_reasoning_effort: defaultEffort.trim() || null,
      env,
      extra_args,
      rescan,
    };
  };

  const handleScanAll = async () => {
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    setScanningAll(true);
    try {
      const list = await api.forHost(targetHostId).scanRuntimes();
      if (isStale()) return;
      applyRuntimesUpdate(targetHostId, list);
      const ready = list.filter((r) => r.status === "ready").length;
      toast.ok(`${targetHostId !== LOCAL_HOST_ID || isRemote ? "远端" : "本机"}支持 ${list.length} 个运行时，${ready} 个就绪`);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setScanningAll(false);
      }
    }
  };

  // 单卡片刷新：只重扫指定运行时，更新其模型列表与就绪状态
  const handleScanOne = async (rt: RuntimeView) => {
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    const baseList = activeRuntimeConfigs;
    setScanningId(rt.runtime_id);
    try {
      const updated = await api.forHost(targetHostId).scanRuntime(rt.runtime_id);
      if (isStale()) return;
      applyRuntimesUpdate(
        targetHostId,
        baseList.map((r) => (r.runtime_id === updated.runtime_id ? updated : r))
      );
      toast.ok(`已刷新 ${updated.display_name}，发现 ${updated.scan?.models.length ?? 0} 个模型`);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setScanningId(null);
      }
    }
  };

  const handleToggleRuntime = async (rt: RuntimeView) => {
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    const baseList = activeRuntimeConfigs;
    const nextEnabled = !rt.enabled;
    setTogglingId(rt.runtime_id);
    // 乐观更新：开关立即翻转到目标状态，扫描期间由刷新按钮转圈提示
    applyRuntimesUpdate(
      targetHostId,
      baseList.map((r) =>
        r.runtime_id === rt.runtime_id ? { ...r, enabled: nextEnabled } : r
      )
    );
    if (nextEnabled) setScanningId(rt.runtime_id);
    try {
      const hostApi = api.forHost(targetHostId);
      let updated = await hostApi.saveRuntimeConfig({
        runtime_id: rt.runtime_id,
        display_name: rt.display_name,
        enabled: nextEnabled,
        binary_path: rt.binary_path ?? null,
        default_model: rt.default_model ?? null,
        default_reasoning_effort: rt.default_reasoning_effort ?? null,
        env: rt.env,
        extra_args: rt.extra_args,
        rescan: false,
      });
      // 重新启用时立即重扫该运行时以刷新模型与状态；扫描失败不回滚已持久化的启用状态
      let scanError: string | null = null;
      if (nextEnabled) {
        try {
          updated = await hostApi.scanRuntime(updated.runtime_id);
        } catch (e) {
          scanError = String(e);
        }
      }
      if (isStale()) return;
      applyRuntimesUpdate(
        targetHostId,
        baseList.map((r) => (r.runtime_id === updated.runtime_id ? updated : r))
      );
      if (selected?.runtime_id === updated.runtime_id) {
        setEnabled(updated.enabled);
      }
      if (scanError) {
        toast.warn(`已启用 ${updated.display_name}，但刷新失败：${scanError}`);
      } else if (updated.enabled) {
        toast.ok(`已启用并刷新 ${updated.display_name}，发现 ${updated.scan?.models.length ?? 0} 个模型`);
      } else {
        toast.ok(`已禁用运行时 ${updated.display_name}`);
      }
    } catch (e) {
      const rolledBack = baseList.map((r) =>
        r.runtime_id === rt.runtime_id ? { ...r, enabled: rt.enabled } : r
      );
      if (isStale()) {
        // 即使已切离目标主机，也必须回滚该远端主机缓存中的乐观更新
        if (targetHostId !== LOCAL_HOST_ID) {
          setHostRuntimesCache(targetHostId, rolledBack);
        }
        return;
      }
      // 保存失败时回滚乐观更新，恢复开关原状态
      applyRuntimesUpdate(targetHostId, rolledBack);
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setTogglingId(null);
        setScanningId(null);
      }
    }
  };

  const handleSave = async (rescan: boolean) => {
    const input = buildInput(rescan);
    if (!input) return;
    const targetHostId = activeHostIdRef.current;
    const seq = hostReqSeqRef.current;
    const isStale = () => activeHostIdRef.current !== targetHostId || hostReqSeqRef.current !== seq;
    const baseList = activeRuntimeConfigs;
    setSaving(true);
    try {
      const updated = await api.forHost(targetHostId).saveRuntimeConfig(input);
      if (isStale()) return;
      applyRuntimesUpdate(
        targetHostId,
        baseList.map((r) => (r.runtime_id === updated.runtime_id ? updated : r))
      );
      toast.ok(`已保存 ${updated.display_name}`);
    } catch (e) {
      if (isStale()) return;
      toast.err(String(e));
    } finally {
      if (!isStale()) {
        setSaving(false);
      }
    }
  };

  const realModels = selected?.scan?.models ?? [];
  const chosenModelObj = realModels.find((m) => m.id === defaultModel);
  const effortChoices = chosenModelObj?.supported_reasoning_efforts ?? [];
  const capabilities = selected?.scan?.capabilities ?? null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <HostScopeBar
        selectedHostId={activeHostId}
        onSelectHost={handleSelectHost}
      />

      {isTargetOffline ? (
        <Panel>
          <PanelBody>
            <RemoteHostOfflineState hostId={activeHostId} resourceLabel="运行时配置" />
          </PanelBody>
        </Panel>
      ) : (
      <div className="zf-config-split">
        <Panel>
          <PanelHeader
            title={isRemoteScope ? "远端运行时" : "可用运行时"}
            icon={<Cpu size={14} strokeWidth={1.5} />}
            actions={
              <Button
                variant="secondary"
                size="sm"
                disabled={scanningAll || scanningId !== null || remoteLoading}
                onClick={() => void handleScanAll()}
              >
                <RefreshCw size={13} strokeWidth={1.5} className={scanningAll || remoteLoading ? "zf-spin" : ""} />
                {scanningAll ? "扫描中..." : remoteLoading ? "加载中…" : "扫描"}
              </Button>
            }
          />
          <PanelBody>
            {activeRuntimeConfigs.length === 0 ? (
              <EmptyState
                icon={<Cpu size={18} strokeWidth={1.5} />}
                title={remoteLoading ? "正在读取远端运行时…" : "未检测到可用运行时"}
                description="点击扫描检测已安装的 CLI 运行时"
                action={
                  <Button
                    variant="primary"
                    size="md"
                    disabled={scanningAll || scanningId !== null || remoteLoading}
                    onClick={() => void handleScanAll()}
                  >
                    <RefreshCw size={14} strokeWidth={1.5} className={scanningAll ? "zf-spin" : ""} />{" "}
                    扫描
                  </Button>
                }
              />
            ) : (
              activeRuntimeConfigs.map((rt) => {
                const authView = resolveRuntimeAuthView(rt, authLabels);
                const meta =
                  authView.authState === "unknown" && rt.enabled && rt.status === "ready"
                    ? { label: authView.label, variant: "neutral" as const }
                    : { label: authView.label, variant: authView.badgeVariant };
                const isSelected = selected?.runtime_id === rt.runtime_id;
                const modelCount = rt.scan?.models.length ?? 0;
                const isToggling = togglingId === rt.runtime_id;
                const isScanning = scanningId === rt.runtime_id;
                // 从扫描模型列表反查默认模型的友好展示名，找不到时回退原始 ID
                const defaultModelInfo = rt.default_model
                  ? rt.scan?.models.find((m) => m.id === rt.default_model)
                  : undefined;
                const defaultModelLabel = defaultModelInfo?.display_name || rt.default_model;
                return (
                  <ListItem
                    key={rt.runtime_id}
                    bordered
                    selected={isSelected}
                    muted={!rt.enabled}
                    onClick={() => setSelectedId(rt.runtime_id)}
                    leading={<RuntimeBrandIcon runtimeId={rt.runtime_id} size={15} />}
                    title={rt.display_name}
                    subtitle={
                      <span className="zf-mono" title={rt.runtime_id}>
                        {rt.scan?.cli_version ?? "-"} · {modelCount} 模型
                      </span>
                    }
                    trailing={
                      <>
                        <Badge
                          variant={meta.variant}
                          dot
                          title={authView.tooltip}
                        >
                          {meta.label}
                        </Badge>
                        <Button
                          variant="ghost"
                          size="icon"
                          title={
                            isScanning
                              ? `正在刷新 ${rt.display_name}…`
                              : `刷新 ${rt.display_name}`
                          }
                          aria-label={
                            isScanning
                              ? `正在刷新 ${rt.display_name}…`
                              : `刷新 ${rt.display_name}`
                          }
                          disabled={isScanning || isToggling || scanningAll || scanningId !== null}
                          onClick={() => void handleScanOne(rt)}
                        >
                          <RefreshCw
                            size={13}
                            strokeWidth={1.5}
                            className={isScanning ? "zf-spin" : ""}
                          />
                        </Button>
                        <Switch
                          checked={rt.enabled}
                          disabled={isToggling || scanningAll || scanningId !== null}
                          tone="ok"
                          title={rt.enabled ? `禁用 ${rt.display_name}` : `启用 ${rt.display_name}`}
                          ariaLabel={rt.enabled ? `禁用 ${rt.display_name}` : `启用 ${rt.display_name}`}
                          onChange={() => void handleToggleRuntime(rt)}
                        />
                      </>
                    }
                    tags={
                      rt.default_model ? (
                        <>
                          <Badge
                            variant="accent"
                            mono={!defaultModelInfo?.display_name}
                            title={
                              defaultModelInfo?.display_name &&
                              defaultModelInfo.display_name !== rt.default_model
                                ? `${defaultModelInfo.display_name} (${rt.default_model})`
                                : rt.default_model
                            }
                          >
                            <ModelBrandIcon
                              modelId={rt.default_model}
                              modelName={defaultModelInfo?.display_name}
                              size={11}
                            />
                            <span>{defaultModelLabel}</span>
                          </Badge>
                          {rt.default_reasoning_effort && (
                            <Badge variant="neutral" title={rt.default_reasoning_effort}>
                              {formatReasoningEffortLabel(rt.default_reasoning_effort)}
                            </Badge>
                          )}
                        </>
                      ) : undefined
                    }
                  />
                );
              })
            )}
          </PanelBody>
        </Panel>

        <Panel>
          {selected ? (
            <>
              <PanelHeader
                icon={<RuntimeBrandIcon runtimeId={selected.runtime_id} size={15} />}
                title={selected.display_name}
                actions={(() => {
                  const selAuth = resolveRuntimeAuthView(selected, authLabels);
                  return (
                    <Badge variant={selAuth.badgeVariant} dot title={selAuth.tooltip}>
                      {selAuth.label}
                    </Badge>
                  );
                })()}
              />

              <PanelBody style={{ gap: 14 }}>
                {(() => {
                  const selAuth = resolveRuntimeAuthView(selected, authLabels);
                  if (
                    !selected.scan?.cli_version &&
                    !selAuth.accountLabel &&
                    !(selAuth.loginHint && selAuth.authState !== "authenticated")
                  ) {
                    return null;
                  }
                  return (
                    <div
                      className="zf-mono"
                      style={{
                        display: "flex",
                        alignItems: "center",
                        flexWrap: "wrap",
                        gap: 6,
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-muted)",
                      }}
                    >
                      <span>
                        {selected.scan?.cli_version ?? "-"}
                        {selAuth.accountLabel ? ` · ${selAuth.accountLabel}` : ""}
                      </span>
                      {selAuth.loginHint && selAuth.authState !== "authenticated" && (
                        <span style={{ color: "var(--zf-text-faint)" }}>
                          · {selAuth.loginHint}
                        </span>
                      )}
                    </div>
                  );
                })()}

                {/* 运行时精细能力只读徽标行：展示传输协议、Skill 挂载方式、MCP、工具策略与 5 项原生 Hook 能力 */}
                {capabilities && (
                  <Card
                    variant="inset"
                    padding="sm"
                    radius="md"
                    style={{ display: "flex", flexDirection: "column", gap: 8 }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        flexWrap: "wrap",
                        gap: 6,
                      }}
                    >
                      <span
                        style={{
                          fontSize: "var(--zf-text-xs)",
                          fontWeight: 500,
                          color: "var(--zf-text-secondary)",
                          marginRight: 2,
                        }}
                      >
                        运行时能力
                      </span>
                      <Badge variant="info" mono title={`传输协议：${capabilities.transport}`}>
                        {TRANSPORT_LABELS[capabilities.transport] ?? capabilities.transport}
                      </Badge>
                      <Badge
                        variant={
                          capabilities.skill_delivery === "native-roots" ? "ok" : "info"
                        }
                        dot={capabilities.skill_delivery === "native-roots"}
                        title={
                          capabilities.skill_delivery === "native-roots"
                            ? "Skill 原生目录挂载：运行时原生发现技能包，系统提示词仅声明必遵技能 ID，避免重复注入"
                            : "Skill 路径索引模式：在系统提示词注入精简路径索引，由模型按需 Read 对应 SKILL.md"
                        }
                      >
                        Skill · {SKILL_DELIVERY_LABELS[capabilities.skill_delivery] ?? capabilities.skill_delivery}
                      </Badge>
                      <Badge
                        variant={capabilities.supports_mcp ? "ok" : "neutral"}
                        dot={capabilities.supports_mcp}
                        title={capabilities.supports_mcp ? "支持原生 MCP" : "不支持原生 MCP"}
                      >
                        MCP
                      </Badge>
                      <Badge
                        variant={capabilities.supports_tool_policy ? "ok" : "neutral"}
                        dot={capabilities.supports_tool_policy}
                        title={
                          capabilities.supports_tool_policy
                            ? "支持工具策略（读写与禁用列表）"
                            : "不支持工具策略"
                        }
                      >
                        工具策略
                      </Badge>
                    </div>

                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        flexWrap: "wrap",
                        gap: 6,
                        paddingTop: 8,
                        borderTop: "1px solid var(--zf-border-subtle)",
                      }}
                    >
                      <span
                        style={{
                          fontSize: "var(--zf-text-xs)",
                          fontWeight: 500,
                          color: "var(--zf-text-secondary)",
                          marginRight: 2,
                        }}
                      >
                        原生 Hook
                      </span>
                      {HOOK_CAPABILITY_ITEMS.map(({ key, label }) => {
                        const supported = Boolean(capabilities.hooks?.[key]);
                        return (
                          <Badge
                            key={key}
                            variant={supported ? "ok" : "neutral"}
                            dot={supported}
                            mono
                            title={`${label}：${supported ? "支持" : "不支持"}`}
                          >
                            {label}
                          </Badge>
                        );
                      })}
                    </div>
                  </Card>
                )}

                <Field label="可执行路径">
                  <div style={{ display: "flex", gap: 8 }}>
                    <Input
                      className="zf-mono"
                      placeholder="自动扫描"
                      value={binaryPath}
                      onChange={(e) => setBinaryPath(e.target.value)}
                    />
                    <Button
                      variant="secondary"
                      size="md"
                      onClick={async () => {
                        if (isRemoteScope) {
                          setRemoteBinPickerOpen(true);
                          return;
                        }
                        if (!isTauriEnv()) return;
                        const picked = await open({ directory: false, multiple: false });
                        if (typeof picked === "string") setBinaryPath(picked);
                      }}
                    >
                      <FolderOpen size={14} strokeWidth={1.5} /> 浏览
                    </Button>
                  </div>
                </Field>

                <div className="zf-form-grid-2">
                  <Field label="默认模型">
                    {realModels.length > 0 ? (
                      <Select
                        value={defaultModel}
                        onValueChange={(nextM) => {
                          setDefaultModel(nextM);
                          const mObj = realModels.find((m) => m.id === nextM);
                          if (mObj?.supported_reasoning_efforts.length) {
                            if (!mObj.supported_reasoning_efforts.includes(defaultEffort)) {
                              setDefaultEffort(
                                mObj.default_reasoning_effort ??
                                  mObj.supported_reasoning_efforts[0] ??
                                  ""
                              );
                            }
                          } else {
                            setDefaultEffort("");
                          }
                        }}
                        options={[
                          { value: "", label: "未指定", textLabel: "未指定" },
                          ...realModels.map((m) => ({
                            value: m.id,
                            label: (
                              <ModelBrandLabel
                                modelId={m.id}
                                modelName={m.display_name}
                                label={m.display_name}
                                size={14}
                              />
                            ),
                            textLabel: m.display_name,
                          })),
                        ]}
                      />
                    ) : (
                      <Input disabled value="" placeholder="未发现模型" />
                    )}
                  </Field>

                  <Field label="思考等级">
                    {effortChoices.length > 0 ? (
                      <Select
                        value={defaultEffort}
                        onChange={(e) => setDefaultEffort(e.target.value)}
                      >
                        <option value="">Default</option>
                        {effortChoices.map((lvl) => (
                          <option key={lvl} value={lvl}>
                            {formatReasoningEffortLabel(lvl)}
                          </option>
                        ))}
                      </Select>
                    ) : (
                      <Input disabled value="" placeholder="不支持" />
                    )}
                  </Field>
                </div>

                <Field label="启动参数">
                  <Input
                    className="zf-mono"
                    placeholder="空格分隔"
                    value={extraArgsText}
                    onChange={(e) => setExtraArgsText(e.target.value)}
                  />
                </Field>

                <Field label="环境变量">
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {envPairs.map((row, idx) => (
                      <div key={idx} className="zf-kv-row">
                        <Input
                          className="zf-mono"
                          placeholder="KEY"
                          value={row.key}
                          onChange={(e) =>
                            setEnvPairs((prev) =>
                              prev.map((item, i) =>
                                i === idx ? { ...item, key: e.target.value } : item
                              )
                            )
                          }
                        />
                        <Input
                          className="zf-mono"
                          placeholder="VALUE"
                          value={row.value}
                          onChange={(e) =>
                            setEnvPairs((prev) =>
                              prev.map((item, i) =>
                                i === idx ? { ...item, value: e.target.value } : item
                              )
                            )
                          }
                        />
                        <Button
                          variant="ghost"
                          size="icon"
                          title="删除变量"
                          aria-label="删除变量"
                          onClick={() =>
                            setEnvPairs((prev) => prev.filter((_, i) => i !== idx))
                          }
                        >
                          <Trash2 size={13} />
                        </Button>
                      </div>
                    ))}
                    <div>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() =>
                          setEnvPairs((prev) => [...prev, { key: "", value: "" }])
                        }
                      >
                        <Plus size={13} strokeWidth={1.5} /> 添加
                      </Button>
                    </div>
                  </div>
                </Field>

                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-text-secondary)",
                    }}
                  >
                    可用模型 ({realModels.length})
                  </div>
                  {realModels.length === 0 ? (
                    <EmptyState title="未发现可用模型" />
                  ) : (
                    <div className="zf-model-list">
                      {realModels.map((m) => {
                        const isDef = defaultModel === m.id;
                        return (
                          <Card
                            key={m.id}
                            as="button"
                            variant="subtle"
                            padding="xs"
                            radius="md"
                            interactive
                            selected={isDef}
                            className="zf-model-row"
                            onClick={() => {
                              setDefaultModel(m.id);
                              if (m.supported_reasoning_efforts.length) {
                                setDefaultEffort(
                                  m.default_reasoning_effort ??
                                    m.supported_reasoning_efforts[0] ??
                                    ""
                                );
                              } else {
                                setDefaultEffort("");
                              }
                            }}
                          >
                            <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                              <ModelBrandIcon
                                modelId={m.id}
                                modelName={m.display_name}
                                size={15}
                              />
                              <div style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 0 }}>
                                <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                  {m.display_name}
                                </strong>
                                <span className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                                  {m.id}
                                  {(() => {
                                    const ctx = formatContextWindowLabel(m.context_window);
                                    return ctx ? ` · ${ctx}` : "";
                                  })()}
                                  {m.supported_reasoning_efforts.length > 0
                                    ? ` · ${m.supported_reasoning_efforts
                                        .map((lv) => formatReasoningEffortLabel(lv))
                                        .join("/")}`
                                    : ""}
                                </span>
                              </div>
                            </div>
                            {isDef && (
                              <span style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: "var(--zf-text-xs)", color: "var(--zf-text-primary)", fontWeight: 500, flexShrink: 0 }}>
                                <Check size={13} strokeWidth={1.5} /> 默认
                              </span>
                            )}
                          </Card>
                        );
                      })}
                    </div>
                  )}
                </div>
              </PanelBody>

              <PanelFooter>
                <div />
                <Button
                  variant="primary"
                  size="md"
                  disabled={saving}
                  onClick={() => void handleSave(false)}
                >
                  <Save size={14} strokeWidth={1.5} /> {saving ? "保存中..." : "保存"}
                </Button>
              </PanelFooter>
            </>
          ) : (
            <PanelBody>
              <EmptyState icon={<Cpu size={18} />} title="选择运行时" />
            </PanelBody>
          )}
        </Panel>
      </div>
      )}

      {isRemoteScope && !isTargetOffline && (
        <RemotePathPickerModal
          open={remoteBinPickerOpen}
          onClose={() => setRemoteBinPickerOpen(false)}
          mode="file"
          title="选择远端运行时可执行文件"
          hostLabel={effectiveRemoteLabel ?? undefined}
          hostId={!isLocalScope ? activeHostId : undefined}
          onSelect={(picked) => setBinaryPath(picked)}
        />
      )}
    </div>
  );
}
