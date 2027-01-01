import { useEffect, useState } from "react";
import { Check, Lock, Plus, Save, Trash2 } from "lucide-react";
import { api } from "../api";
import { Badge, Button, Card, Field, Input, Modal, toast } from "../components/ui";
import {
  LOCAL_HOST_ID,
  type HostId,
  type SharedMcpServer,
  type SharedSkill,
  type WorkspaceRecord,
} from "../types";

interface Props {
  open: boolean;
  /** 目标主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  workspace: WorkspaceRecord | null;
  sharedSkills?: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onClose: () => void;
  onSaved: (ws: WorkspaceRecord) => void;
}

export function WorkspaceConfigModal({
  open,
  hostId = LOCAL_HOST_ID,
  workspace,
  sharedMcps,
  onClose,
  onSaved,
}: Props) {
  const [name, setName] = useState("");
  const [maxConcurrency, setMaxConcurrency] = useState(3);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-ui"]);
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [checkPairs, setCheckPairs] = useState<Array<{ slot: string; command: string }>>([]);
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!open || !workspace) return;
    setName(workspace.name);
    setMaxConcurrency(Math.max(1, workspace.max_concurrency || 3));
    setMcps(Array.from(new Set(["zeroflow-ui", ...workspace.mcps.filter((m) => m !== "zeroflow-core")])));
    setEnvPairs(Object.entries(workspace.env).map(([key, value]) => ({ key, value })));
    setCheckPairs([]);
    let cancelled = false;
    void api
      .forHost(hostId)
      .getProjectHarnessConfig(workspace.id)
      .then((checks) => {
        if (cancelled) return;
        setCheckPairs(
          Object.entries(checks).map(([slot, command]) => ({ slot, command }))
        );
      })
      .catch(() => {
        if (!cancelled) setCheckPairs([]);
      });
    return () => {
      cancelled = true;
    };
  }, [open, hostId, workspace]);

  if (!workspace) return null;

  const handleSave = async () => {
    setSaving(true);
    try {
      const env: Record<string, string> = {};
      for (const row of envPairs) {
        const k = row.key.trim();
        if (k) env[k] = row.value;
      }
      const checks: Record<string, string> = {};
      for (const row of checkPairs) {
        const s = row.slot.trim();
        const c = row.command.trim();
        if (s && c) checks[s] = c;
      }
      const hostApi = api.forHost(hostId);
      const [updated] = await Promise.all([
        hostApi.updateWorkspaceConfig({
          workspace_id: workspace.id,
          name: name.trim() || workspace.name,
          max_concurrency: Math.max(1, Number(maxConcurrency) || 3),
          // v4.0 三层配置分离：Skills 与 Hooks 归属 Agent 预设与工作流节点，运行时与模型统一在发起会话时选择
          skills: workspace.skills,
          mcps: Array.from(new Set(["zeroflow-ui", ...mcps.filter((m) => m !== "zeroflow-core")])),
          hooks: workspace.hooks,
          cli_tools: ["zf"],
          env,
        }),
        hostApi.saveProjectHarnessConfig(workspace.id, checks),
      ]);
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
        <div className="zf-form-grid-2">
          <Field label="项目名称">
            <Input value={name} onChange={(e) => setName(e.target.value)} />
          </Field>
          <Field label="并发上限" hint="1~16">
            <Input
              type="number"
              min={1}
              max={16}
              value={maxConcurrency}
              onChange={(e) => setMaxConcurrency(Math.max(1, Number(e.target.value) || 1))}
            />
          </Field>
        </div>

        <Field label="项目专属挂载 MCP" hint="zeroflow-ui 强 UI 交互 MCP 内核必启；编排/交付走 zf CLI；此处可追加数据库/仓库等第三方 MCP">
          <div className="zf-picker-grid">
            {sharedMcps.map((mcp) => {
              const locked = mcp.id === "zeroflow-ui" || mcp.id === "zeroflow-core";
              const checked = locked || mcps.includes(mcp.id);
              return (
                <Card
                  key={mcp.id}
                  as="button"
                  variant="subtle"
                  tone={checked ? "accent" : "neutral"}
                  padding="sm"
                  radius="md"
                  interactive
                  disabled={locked}
                  className="zf-picker-card"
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
                    <code className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                      {mcp.id}
                    </code>
                  </span>
                </Card>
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
                title="删除环境变量"
                aria-label="删除环境变量"
                onClick={() => setEnvPairs((prev) => prev.filter((_, i) => i !== idx))}
              >
                <Trash2 size={13} />
              </Button>
            </div>
          ))}
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              项目验证槽位（.zeroflow/project.yaml）({checkPairs.length})
            </strong>
            <Button
              variant="outline"
              size="xs"
              onClick={() => setCheckPairs((prev) => [...prev, { slot: "", command: "" }])}
            >
              <Plus size={12} /> 添加槽位
            </Button>
          </div>
          {checkPairs.map((row, idx) => (
            <div key={idx} className="zf-kv-row">
              <Input
                className="zf-mono"
                placeholder="槽位名（如 test / lint）"
                value={row.slot}
                onChange={(e) =>
                  setCheckPairs((prev) =>
                    prev.map((r, i) => (i === idx ? { ...r, slot: e.target.value } : r))
                  )
                }
              />
              <Input
                className="zf-mono"
                placeholder="验证命令（如 cargo test）"
                value={row.command}
                onChange={(e) =>
                  setCheckPairs((prev) =>
                    prev.map((r, i) => (i === idx ? { ...r, command: e.target.value } : r))
                  )
                }
              />
              <Button
                variant="ghost"
                size="icon"
                title="删除验证槽位"
                aria-label="删除验证槽位"
                onClick={() => setCheckPairs((prev) => prev.filter((_, i) => i !== idx))}
              >
                <Trash2 size={13} />
              </Button>
            </div>
          ))}
          {checkPairs.length === 0 && (
            <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
              留空则工作流中的 `slot` 门禁默认自动跳过（可随时在此按需绑定）。
            </span>
          )}
        </div>
      </div>
    </Modal>
  );
}
