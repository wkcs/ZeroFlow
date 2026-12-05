import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Cpu,
  FolderOpen,
  Plus,
  RefreshCw,
  Save,
  Sparkles,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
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
  ToastBanner,
} from "../components/ui";
import type { RuntimeConfigInput, RuntimeStatus, RuntimeView } from "../types";

interface Props {
  runtimeConfigs: RuntimeView[];
  onUpdated: (next: RuntimeView[]) => void;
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

export function RuntimesView({ runtimeConfigs, onUpdated }: Props) {
  const [selectedId, setSelectedId] = useState<string>(
    runtimeConfigs[0]?.runtime_id ?? "codex"
  );
  const [scanningAll, setScanningAll] = useState(false);
  const [scanningOne, setScanningOne] = useState(false);
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<{ tone: "info" | "ok" | "err"; text: string } | null>(
    null
  );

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

  const buildInput = (rescan: boolean): RuntimeConfigInput | null => {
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
      enabled,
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
    setNotice(null);
    try {
      const list = await api.scanLocalRuntimes();
      onUpdated(list);
      const ready = list.filter((r) => r.status === "ready").length;
      setNotice({ tone: "ok", text: `${ready}/${list.length} 在线` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    } finally {
      setScanningAll(false);
    }
  };

  const handleScanOne = async () => {
    if (!selected) return;
    setScanningOne(true);
    setNotice(null);
    try {
      const updated = await api.scanRuntime(selected.runtime_id);
      onUpdated(runtimeConfigs.map((r) => (r.runtime_id === updated.runtime_id ? updated : r)));
      setNotice({ tone: "ok", text: `${updated.display_name}: ${updated.status}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    } finally {
      setScanningOne(false);
    }
  };

  const handleSave = async (rescan: boolean) => {
    const input = buildInput(rescan);
    if (!input) return;
    setSaving(true);
    setNotice(null);
    try {
      const updated = await api.saveRuntimeConfig(input);
      onUpdated(runtimeConfigs.map((r) => (r.runtime_id === updated.runtime_id ? updated : r)));
      setNotice({ tone: "ok", text: `已保存 ${updated.display_name}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  const readyCount = runtimeConfigs.filter((r) => r.status === "ready").length;
  const realModels = selected?.scan?.models ?? [];
  const chosenModelObj = realModels.find((m) => m.id === defaultModel);
  const effortChoices = chosenModelObj?.supported_reasoning_efforts ?? [];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Cpu size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">运行时</h2>
          <Badge variant={readyCount > 0 ? "ok" : "warn"} dot className="zf-tabular">
            {readyCount}/{runtimeConfigs.length}
          </Badge>
        </div>

        <Button
          variant="primary"
          size="sm"
          disabled={scanningAll}
          onClick={() => void handleScanAll()}
        >
          <RefreshCw size={14} className={scanningAll ? "zf-spin" : ""} />
          {scanningAll ? "扫描中..." : "扫描本机"}
        </Button>
      </div>

      {notice && (
        <ToastBanner tone={notice.tone} onClose={() => setNotice(null)}>
          {notice.text}
        </ToastBanner>
      )}

      <div className="zf-config-split">
        <Panel>
          <PanelHeader title="Runtimes" icon={<Cpu size={14} />} />
          <PanelBody>
            {runtimeConfigs.map((rt) => {
              const meta = STATUS_META[rt.status] ?? STATUS_META.offline;
              const isSelected = selected?.runtime_id === rt.runtime_id;
              const modelCount = rt.scan?.models.length ?? 0;
              return (
                <Card
                  key={rt.runtime_id}
                  variant="interactive"
                  selected={isSelected}
                  padding="sm"
                  onClick={() => setSelectedId(rt.runtime_id)}
                  style={{ display: "flex", flexDirection: "column", gap: 6 }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                    <strong style={{ fontSize: "var(--zf-text-sm)" }}>{rt.display_name}</strong>
                    <Badge variant={meta.variant} dot>
                      {meta.label}
                    </Badge>
                  </div>

                  <div className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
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
            })}
          </PanelBody>
        </Panel>

        <Panel>
          {selected ? (
            <>
              <PanelHeader
                title={`${selected.display_name} (${selected.runtime_id})`}
                actions={
                  <div style={{ display: "flex", gap: 6 }}>
                    <Badge variant={STATUS_META[selected.status].variant} dot>
                      {STATUS_META[selected.status].label}
                    </Badge>
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={scanningOne}
                      onClick={() => void handleScanOne()}
                    >
                      <RefreshCw size={12} className={scanningOne ? "zf-spin" : ""} /> 扫描
                    </Button>
                  </div>
                }
              />

              <PanelBody style={{ gap: 14 }}>
                <Card variant="subtle" padding="sm" style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                  <div className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                    路径: {selected.scan?.binary_path ?? selected.binary_path ?? "-"}
                  </div>
                  {(selected.scan?.cli_version || selected.scan?.account_label) && (
                    <div className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                      {selected.scan?.cli_version ?? "-"}
                      {selected.scan?.account_label ? ` · ${selected.scan.account_label}` : ""}
                    </div>
                  )}
                </Card>

                <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: "var(--zf-text-sm)" }}>
                  <input
                    type="checkbox"
                    checked={enabled}
                    onChange={(e) => setEnabled(e.target.checked)}
                  />
                  启用
                </label>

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
                      onClick={async () => {
                        if (!isTauriEnv()) return;
                        const picked = await open({ directory: false, multiple: false });
                        if (typeof picked === "string") setBinaryPath(picked);
                      }}
                    >
                      <FolderOpen size={14} /> 浏览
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
                        size="xs"
                        onClick={() =>
                          setEnvPairs((prev) => [...prev, { key: "", value: "" }])
                        }
                      >
                        <Plus size={12} /> 添加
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
                      fontWeight: 600,
                      color: "var(--zf-text-secondary)",
                    }}
                  >
                    <Sparkles size={13} /> 可用模型 ({realModels.length})
                  </div>
                  {realModels.length === 0 ? (
                    <EmptyState title="未发现可用模型" />
                  ) : (
                    <div className="zf-picker-grid">
                      {realModels.map((m) => {
                        const isDef = defaultModel === m.id;
                        return (
                          <Card
                            key={m.id}
                            variant={isDef ? "elevated" : "subtle"}
                            selected={isDef}
                            padding="sm"
                            style={{ display: "flex", flexDirection: "column", gap: 4 }}
                          >
                            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                              <strong style={{ fontSize: "var(--zf-text-xs)" }}>
                                {m.display_name}
                              </strong>
                              <Button
                                variant={isDef ? "success" : "outline"}
                                size="xs"
                                onClick={() => {
                                  setDefaultModel(m.id);
                                  if (m.supported_reasoning_efforts.length) {
                                    setDefaultEffort(
                                      m.default_reasoning_effort ??
                                        m.supported_reasoning_efforts[0]
                                    );
                                  } else {
                                    setDefaultEffort("");
                                  }
                                }}
                              >
                                {isDef ? <Check size={11} /> : null}
                                {isDef ? "默认" : "选用"}
                              </Button>
                            </div>
                            <code className="zf-model-id">{m.id}</code>
                            <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 2 }}>
                              {m.context_window > 0 && (
                                <Badge variant="neutral" mono>
                                  {Math.round(m.context_window / 1000)}K
                                </Badge>
                              )}
                              {m.supported_reasoning_efforts.length > 0 && (
                                <Badge variant="info" mono>
                                  {m.supported_reasoning_efforts.join("/")}
                                </Badge>
                              )}
                            </div>
                          </Card>
                        );
                      })}
                    </div>
                  )}
                </div>
              </PanelBody>

              <PanelFooter style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={saving}
                  onClick={() => void handleSave(false)}
                >
                  <Save size={14} /> 保存
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={saving}
                  onClick={() => void handleSave(true)}
                >
                  <RefreshCw size={14} /> 保存并扫描
                </Button>
              </PanelFooter>
            </>
          ) : (
            <EmptyState title="暂无运行时" />
          )}
        </Panel>
      </div>
    </div>
  );
}
