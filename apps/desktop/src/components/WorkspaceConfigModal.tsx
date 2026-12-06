import { useEffect, useState } from "react";
import { Check, Lock, Plus, Save, Trash2 } from "lucide-react";
import { api } from "../api";
import { Badge, Button, Field, Input, Modal, Select, toast } from "../components/ui";
import type {
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WorkspaceRecord,
} from "../types";

interface Props {
  open: boolean;
  workspace: WorkspaceRecord | null;
  runtimeConfigs: RuntimeView[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onClose: () => void;
  onSaved: (ws: WorkspaceRecord) => void;
}

function parseCommaList(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(",")) {
    const t = part.trim();
    if (t && !seen.has(t)) {
      seen.add(t);
      out.push(t);
    }
  }
  return out;
}

export function WorkspaceConfigModal({
  open,
  workspace,
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  onClose,
  onSaved,
}: Props) {
  const [name, setName] = useState("");
  const [defaultRuntime, setDefaultRuntime] = useState("claude-code");
  const [defaultModel, setDefaultModel] = useState("");
  const [defaultEffort, setDefaultEffort] = useState("");
  const [maxConcurrency, setMaxConcurrency] = useState(3);
  const [skills, setSkills] = useState<string[]>([]);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-core"]);
  const [hooksText, setHooksText] = useState("");
  const [cliText, setCliText] = useState("");
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [saving, setSaving] = useState(false);

  const selectableRuntimes = runtimeConfigs.filter(
    (r) => r.enabled || r.runtime_id === defaultRuntime
  );

  useEffect(() => {
    if (!open || !workspace) return;
    setName(workspace.name);
    const fallbackRt =
      runtimeConfigs.find((r) => r.enabled)?.runtime_id ?? "claude-code";
    setDefaultRuntime(
      workspace.default_runtime && workspace.default_runtime !== "zero"
        ? workspace.default_runtime
        : fallbackRt
    );
    setDefaultModel(workspace.default_model ?? "");
    setDefaultEffort(workspace.default_reasoning_effort ?? "");
    setMaxConcurrency(Math.max(1, workspace.max_concurrency || 3));
    setSkills([...workspace.skills]);
    setMcps(Array.from(new Set(["zeroflow-core", ...workspace.mcps])));
    setHooksText(workspace.hooks.join(", "));
    setCliText(workspace.cli_tools.filter((c) => c !== "zf").join(", "));
    setEnvPairs(Object.entries(workspace.env).map(([key, value]) => ({ key, value })));
  }, [open, workspace, runtimeConfigs]);

  if (!workspace) return null;

  const rtObj = runtimeConfigs.find((r) => r.runtime_id === defaultRuntime) ?? null;
  const scannedModels = rtObj?.scan?.models ?? [];
  const selectedModelObj = scannedModels.find((m) => m.id === defaultModel) ?? null;
  const defaultModelObj =
    scannedModels.find((m) => m.id === rtObj?.default_model) ??
    scannedModels.find((m) => m.is_default) ??
    scannedModels[0] ??
    null;
  const effectiveModelObj = selectedModelObj ?? defaultModelObj;
  const supportedEfforts = effectiveModelObj?.supported_reasoning_efforts ?? [];

  const handleSave = async () => {
    setSaving(true);
    try {
      const env: Record<string, string> = {};
      for (const row of envPairs) {
        const k = row.key.trim();
        if (k) env[k] = row.value;
      }
      const updated = await api.updateWorkspaceConfig({
        workspace_id: workspace.id,
        name: name.trim() || workspace.name,
        default_runtime: defaultRuntime,
        default_model: defaultModel.trim() || null,
        default_reasoning_effort: defaultEffort.trim() || null,
        max_concurrency: Math.max(1, Number(maxConcurrency) || 3),
        skills,
        mcps: Array.from(new Set(["zeroflow-core", ...mcps])),
        hooks: parseCommaList(hooksText),
        cli_tools: Array.from(new Set(["zf", ...parseCommaList(cliText)])),
        env,
      });
      onSaved(updated);
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={`项目配置 · ${workspace.name}`}
      subtitle={workspace.root_path}
      size="lg"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            取消
          </Button>
          <Button variant="primary" disabled={saving} onClick={() => void handleSave()}>
            <Save size={14} /> {saving ? "保存中..." : "保存"}
          </Button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        <div className="zf-form-grid-2">
          <Field label="名称">
            <Input value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <Field label="并发上限">
            <Input
              type="number"
              min={1}
              max={16}
              value={maxConcurrency}
              onChange={(e) => setMaxConcurrency(Math.max(1, Number(e.target.value) || 1))}
            />
          </Field>
        </div>

        <div className="zf-form-grid-2">
          <Field label="默认 Runtime">
            <Select
              value={defaultRuntime}
              onChange={(e) => {
                setDefaultRuntime(e.target.value);
                setDefaultModel("");
                setDefaultEffort("");
              }}
            >
              {selectableRuntimes.map((rt) => (
                <option key={rt.runtime_id} value={rt.runtime_id} disabled={!rt.enabled}>
                  {rt.display_name} ({rt.runtime_id}){rt.enabled ? "" : " [已禁用]"}
                </option>
              ))}
            </Select>
          </Field>

          <Field label="默认模型">
            <Select
              value={defaultModel}
              onChange={(e) => {
                setDefaultModel(e.target.value);
                setDefaultEffort("");
              }}
            >
              <option value="">
                跟随 Runtime{rtObj?.default_model ? ` (${rtObj.default_model})` : ""}
              </option>
              {defaultModel && !scannedModels.some((m) => m.id === defaultModel) && (
                <option value={defaultModel}>{defaultModel}</option>
              )}
              {scannedModels.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.display_name} ({m.id})
                </option>
              ))}
            </Select>
          </Field>
        </div>

        {supportedEfforts.length > 0 && (
          <Field label="思考等级">
            <Select value={defaultEffort} onChange={(e) => setDefaultEffort(e.target.value)}>
              <option value="">跟随默认</option>
              {supportedEfforts.map((eff) => (
                <option key={eff} value={eff}>
                  {eff}
                </option>
              ))}
            </Select>
          </Field>
        )}

        <Field label="Skills">
          <div className="zf-picker-grid">
            {sharedSkills.map((sk) => {
              const checked = skills.includes(sk.id);
              return (
                <button
                  key={sk.id}
                  type="button"
                  className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                  onClick={() =>
                    setSkills((prev) =>
                      prev.includes(sk.id) ? prev.filter((x) => x !== sk.id) : [...prev, sk.id]
                    )
                  }
                >
                  <span
                    style={{
                      width: 15,
                      height: 15,
                      marginTop: 2,
                      borderRadius: 4,
                      border: "1px solid var(--zf-border-strong)",
                      display: "inline-flex",
                      alignItems: "center",
                      justifyContent: "center",
                      background: checked ? "var(--zf-accent)" : "transparent",
                      color: "var(--zf-accent-fg)",
                      flexShrink: 0,
                    }}
                  >
                    {checked && <Check size={10} />}
                  </span>
                  <span style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 0 }}>
                    <strong style={{ fontSize: "var(--zf-text-xs)" }}>{sk.name}</strong>
                    <code className="zf-mono" style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}>
                      {sk.id}
                    </code>
                  </span>
                </button>
              );
            })}
          </div>
        </Field>

        <Field label="MCP">
          <div className="zf-picker-grid">
            {sharedMcps.map((mcp) => {
              const locked = mcp.id === "zeroflow-core";
              const checked = locked || mcps.includes(mcp.id);
              return (
                <button
                  key={mcp.id}
                  type="button"
                  className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                  onClick={() => {
                    if (locked) return;
                    setMcps((prev) =>
                      prev.includes(mcp.id) ? prev.filter((x) => x !== mcp.id) : [...prev, mcp.id]
                    );
                  }}
                >
                  <span
                    style={{
                      width: 15,
                      height: 15,
                      marginTop: 2,
                      borderRadius: 4,
                      border: "1px solid var(--zf-border-strong)",
                      display: "inline-flex",
                      alignItems: "center",
                      justifyContent: "center",
                      background: checked ? "var(--zf-accent)" : "transparent",
                      color: "var(--zf-accent-fg)",
                      flexShrink: 0,
                    }}
                  >
                    {locked ? <Lock size={10} /> : checked ? <Check size={10} /> : null}
                  </span>
                  <span style={{ display: "flex", flexDirection: "column", gap: 2, minWidth: 0 }}>
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
                      <strong style={{ fontSize: "var(--zf-text-xs)" }}>{mcp.name}</strong>
                      <Badge variant="neutral" mono>
                        {mcp.transport}
                      </Badge>
                    </span>
                    <code className="zf-mono" style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}>
                      {mcp.id}
                    </code>
                  </span>
                </button>
              );
            })}
          </div>
        </Field>

        <div className="zf-form-grid-2">
          <Field label="CLI 工具">
            <Input
              value={cliText}
              placeholder="cargo, git, npm"
              onChange={(e) => setCliText(e.target.value)}
            />
          </Field>
          <Field label="Hooks">
            <Input
              value={hooksText}
              placeholder="逗号分隔"
              onChange={(e) => setHooksText(e.target.value)}
            />
          </Field>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              环境变量 ({envPairs.length})
            </strong>
            <Button
              variant="outline"
              size="xs"
              onClick={() => setEnvPairs((prev) => [...prev, { key: "", value: "" }])}
            >
              <Plus size={12} /> 添加
            </Button>
          </div>
          {envPairs.map((row, idx) => (
            <div key={idx} className="zf-kv-row">
              <Input
                placeholder="KEY"
                value={row.key}
                onChange={(e) =>
                  setEnvPairs((prev) =>
                    prev.map((r, i) => (i === idx ? { ...r, key: e.target.value } : r))
                  )
                }
              />
              <Input
                placeholder="VALUE"
                value={row.value}
                onChange={(e) =>
                  setEnvPairs((prev) =>
                    prev.map((r, i) => (i === idx ? { ...r, value: e.target.value } : r))
                  )
                }
              />
              <Button
                variant="ghost"
                size="icon"
                aria-label="删除"
                onClick={() => setEnvPairs((prev) => prev.filter((_, i) => i !== idx))}
              >
                <Trash2 size={13} />
              </Button>
            </div>
          ))}
        </div>
      </div>
    </Modal>
  );
}
