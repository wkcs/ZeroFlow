import { useEffect, useState } from "react";
import { Check, Info, Lock, Plus, Save, Trash2 } from "lucide-react";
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
  sharedSkills?: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onClose: () => void;
  onSaved: (ws: WorkspaceRecord) => void;
}

export function WorkspaceConfigModal({
  open,
  workspace,
  runtimeConfigs,
  sharedMcps,
  onClose,
  onSaved,
}: Props) {
  const [name, setName] = useState("");
  const [defaultRuntime, setDefaultRuntime] = useState("claude-code");
  const [defaultModel, setDefaultModel] = useState("");
  const [defaultEffort, setDefaultEffort] = useState("");
  const [maxConcurrency, setMaxConcurrency] = useState(3);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-core"]);
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [saving, setSaving] = useState(false);

  const selectableRuntimes = runtimeConfigs.filter(
    (r) => r.enabled || r.runtime_id === defaultRuntime
  );

  useEffect(() => {
    if (!open || !workspace) return;
    setName(workspace.name);
    const fallbackRt = runtimeConfigs.find((r) => r.enabled)?.runtime_id ?? "claude-code";
    setDefaultRuntime(workspace.default_runtime || fallbackRt);
    setDefaultModel(workspace.default_model ?? "");
    setDefaultEffort(workspace.default_reasoning_effort ?? "");
    setMaxConcurrency(Math.max(1, workspace.max_concurrency || 3));
    setMcps(Array.from(new Set(["zeroflow-core", ...workspace.mcps])));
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
        // v4.0 三层配置分离：Skills 与 Hooks 归属 Agent 预设与工作流节点，保留既有值不重复配置
        skills: workspace.skills,
        mcps: Array.from(new Set(["zeroflow-core", ...mcps])),
        hooks: workspace.hooks,
        cli_tools: ["zf"],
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
      size="md"
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            取消
          </Button>
          <Button variant="primary" disabled={saving} onClick={() => void handleSave()}>
            <Save size={14} /> {saving ? "保存中..." : "保存配置"}
          </Button>
        </>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        <div className="zf-config-hint-banner">
          <Info size={13} style={{ flexShrink: 0, marginTop: 1 }} />
          <span>
            此处仅配置<strong>项目级默认执行参数</strong>（兜底 Runtime、并发上限、项目专属 MCP 与环境变量）。角色技能与提示词归属 Agent 或节点就地微调。
          </span>
        </div>

        <div className="zf-form-grid-2">
          <Field label="项目名称">
            <Input value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <Field label="并发子任务上限" hint="动态裂化同时运行的 Agent 上限">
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
          <Field label="默认思考等级">
            <Select value={defaultEffort} onChange={(e) => setDefaultEffort(e.target.value)}>
              <option value="">跟随模型默认</option>
              {supportedEfforts.map((eff) => (
                <option key={eff} value={eff}>
                  {eff}
                </option>
              ))}
            </Select>
          </Field>
        )}

        <Field label="项目专属挂载 MCP" hint="zeroflow-core 内核强制挂载；此处可为本项目额外追加数据库/仓库等 MCP">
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
                    <code className="zf-mono" style={{ fontSize: "10.5px", color: "var(--zf-text-muted)" }}>
                      {mcp.id}
                    </code>
                  </span>
                </button>
              );
            })}
          </div>
        </Field>

        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              项目环境变量 ({envPairs.length})
            </strong>
            <Button
              variant="outline"
              size="xs"
              onClick={() => setEnvPairs((prev) => [...prev, { key: "", value: "" }])}
            >
              <Plus size={12} /> 添加变量
            </Button>
          </div>
          {envPairs.map((row, idx) => (
            <div key={idx} className="zf-kv-row">
              <Input
                className="zf-mono"
                placeholder="KEY"
                value={row.key}
                onChange={(e) =>
                  setEnvPairs((prev) =>
                    prev.map((r, i) => (i === idx ? { ...r, key: e.target.value } : r))
                  )
                }
              />
              <Input
                className="zf-mono"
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
