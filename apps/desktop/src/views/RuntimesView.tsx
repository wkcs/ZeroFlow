import { useEffect, useState } from "react";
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
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  Select,
  toast,
} from "../components/ui";
import type { RuntimeConfigInput, RuntimeStatus, RuntimeView } from "../types";

interface Props {
  runtimeConfigs: RuntimeView[];
  onUpdated: (next: RuntimeView[]) => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
}

const STATUS_META: Record<
  RuntimeStatus,
  { label: string; variant: "ok" | "warn" | "err" | "neutral" }
> = {
  ready: { label: "就绪", variant: "ok" },
  need_login: { label: "需登录", variant: "warn" },
  offline: { label: "离线", variant: "err" },
  disabled: { label: "已禁用", variant: "neutral" },
};

export function RuntimesView({ runtimeConfigs, onUpdated, isRemote = false, remoteLabel }: Props) {
  const [selectedId, setSelectedId] = useState<string>(
    runtimeConfigs[0]?.runtime_id ?? ""
  );
  const [scanningAll, setScanningAll] = useState(false);
  const [saving, setSaving] = useState(false);
  const [togglingId, setTogglingId] = useState<string | null>(null);
  const [remoteBinPickerOpen, setRemoteBinPickerOpen] = useState(false);

  const [enabled, setEnabled] = useState(true);
  const [binaryPath, setBinaryPath] = useState("");
  const [defaultModel, setDefaultModel] = useState("");
  const [defaultEffort, setDefaultEffort] = useState("");
  const [extraArgsText, setExtraArgsText] = useState("");
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);

  const selected =
    runtimeConfigs.find((r) => r.runtime_id === selectedId) ?? runtimeConfigs[0] ?? null;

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
    setScanningAll(true);
    try {
      const list = await api.scanLocalRuntimes();
      onUpdated(list);
      const ready = list.filter((r) => r.status === "ready").length;
      toast.ok(`${isRemote ? "远端" : "本机"}支持 ${list.length} 个运行时，${ready} 个就绪`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setScanningAll(false);
    }
  };

  const handleToggleRuntime = async (rt: RuntimeView) => {
    const nextEnabled = !rt.enabled;
    setTogglingId(rt.runtime_id);
    try {
      const updated = await api.saveRuntimeConfig({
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
      onUpdated(runtimeConfigs.map((r) => (r.runtime_id === updated.runtime_id ? updated : r)));
      if (selected?.runtime_id === updated.runtime_id) {
        setEnabled(updated.enabled);
      }
      toast.ok(
        updated.enabled
          ? `已启用运行时 ${updated.display_name}`
          : `已禁用运行时 ${updated.display_name}`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setTogglingId(null);
    }
  };

  const handleSave = async (rescan: boolean) => {
    const input = buildInput(rescan);
    if (!input) return;
    setSaving(true);
    try {
      const updated = await api.saveRuntimeConfig(input);
      onUpdated(runtimeConfigs.map((r) => (r.runtime_id === updated.runtime_id ? updated : r)));
      toast.ok(`已保存 ${updated.display_name}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const realModels = selected?.scan?.models ?? [];
  const chosenModelObj = realModels.find((m) => m.id === defaultModel);
  const effortChoices = chosenModelObj?.supported_reasoning_efforts ?? [];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-config-split">
        <Panel>
          <PanelHeader
            title={isRemote ? "远端运行时" : "可用运行时"}
            icon={<Cpu size={14} strokeWidth={1.5} />}
            actions={
              <Button
                variant="secondary"
                size="sm"
                disabled={scanningAll}
                onClick={() => void handleScanAll()}
              >
                <RefreshCw size={13} strokeWidth={1.5} className={scanningAll ? "zf-spin" : ""} />
                {scanningAll ? "扫描中..." : "扫描"}
              </Button>
            }
          />
          <PanelBody>
            {runtimeConfigs.length === 0 ? (
              <EmptyState
                icon={<Cpu size={18} strokeWidth={1.5} />}
                title="未检测到可用运行时"
                description={`支持 Claude Code、Codex、OpenCode 与 Cursor。`}
                action={
                  <Button
                    variant="primary"
                    size="md"
                    disabled={scanningAll}
                    onClick={() => void handleScanAll()}
                  >
                    <RefreshCw size={14} strokeWidth={1.5} className={scanningAll ? "zf-spin" : ""} />{" "}
                    扫描
                  </Button>
                }
              />
            ) : (
              runtimeConfigs.map((rt) => {
                const meta = STATUS_META[rt.status] ?? STATUS_META.offline;
                const isSelected = selected?.runtime_id === rt.runtime_id;
                const modelCount = rt.scan?.models.length ?? 0;
                const isToggling = togglingId === rt.runtime_id;
                return (
                  <Card
                    key={rt.runtime_id}
                    variant="interactive"
                    selected={isSelected}
                    padding="sm"
                    onClick={() => setSelectedId(rt.runtime_id)}
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 6,
                      opacity: rt.enabled ? 1 : 0.65,
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        gap: 6,
                      }}
                    >
                      <strong style={{ fontSize: "var(--zf-text-sm)" }}>{rt.display_name}</strong>
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <Badge variant={meta.variant} dot>
                          {meta.label}
                        </Badge>
                        <button
                          type="button"
                          role="switch"
                          aria-checked={rt.enabled}
                          disabled={isToggling}
                          title={rt.enabled ? `禁用 ${rt.display_name}` : `启用 ${rt.display_name}`}
                          aria-label={rt.enabled ? `禁用 ${rt.display_name}` : `启用 ${rt.display_name}`}
                          className={`zf-switch ${rt.enabled ? "is-on" : ""}`.trim()}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleToggleRuntime(rt);
                          }}
                        >
                          <span className="zf-switch-thumb" />
                        </button>
                      </div>
                    </div>

                    <div
                      className="zf-mono"
                      style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                    >
                      {rt.runtime_id} · {rt.scan?.cli_version ?? "-"} · {modelCount} 模型
                    </div>

                    {rt.default_model && (
                      <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                        <Badge variant="accent" mono>
                          {rt.default_model}
                        </Badge>
                        {rt.default_reasoning_effort && (
                          <Badge variant="neutral" mono>
                            {rt.default_reasoning_effort}
                          </Badge>
                        )}
                      </div>
                    )}
                  </Card>
                );
              })
            )}
          </PanelBody>
        </Panel>

        <Panel>
          {selected ? (
            <>
              <PanelHeader
                title={`${selected.display_name} (${selected.runtime_id})`}
                actions={
                  <Badge variant={STATUS_META[selected.status].variant} dot>
                    {STATUS_META[selected.status].label}
                  </Badge>
                }
              />

              <PanelBody style={{ gap: 14 }}>
                {(selected.scan?.cli_version || selected.scan?.account_label) && (
                  <div className="zf-mono" style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                    {selected.scan?.cli_version ?? "-"}
                    {selected.scan?.account_label ? ` · ${selected.scan.account_label}` : ""}
                  </div>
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
                        if (isRemote) {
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
                        onChange={(e) => {
                          const nextM = e.target.value;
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
                      >
                        <option value="">未指定</option>
                        {realModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.display_name} ({m.id})
                          </option>
                        ))}
                      </Select>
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
                        <option value="">默认</option>
                        {effortChoices.map((lvl) => (
                          <option key={lvl} value={lvl}>
                            {lvl}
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
                          <button
                            key={m.id}
                            type="button"
                            className={`zf-model-row ${isDef ? "is-default" : ""}`.trim()}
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
                            <div style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 0 }}>
                              <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                {m.display_name}
                              </strong>
                              <span className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                                {m.id}
                                {m.context_window > 0 ? ` · ${Math.round(m.context_window / 1000)}K` : ""}
                                {m.supported_reasoning_efforts.length > 0
                                  ? ` · ${m.supported_reasoning_efforts.join("/")}`
                                  : ""}
                              </span>
                            </div>
                            {isDef && (
                              <span style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: "var(--zf-text-xs)", color: "var(--zf-text-primary)", fontWeight: 500, flexShrink: 0 }}>
                                <Check size={13} strokeWidth={1.5} /> 默认
                              </span>
                            )}
                          </button>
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

      {isRemote && (
        <RemotePathPickerModal
          open={remoteBinPickerOpen}
          onClose={() => setRemoteBinPickerOpen(false)}
          mode="file"
          title="选择远端运行时可执行文件"
          hostLabel={remoteLabel ?? undefined}
          onSelect={(picked) => setBinaryPath(picked)}
        />
      )}
    </div>
  );
}
