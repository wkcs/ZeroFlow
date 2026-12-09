import { useEffect, useState } from "react";
import { Bot, Check, Copy, Lock, Save, X } from "lucide-react";
import { api } from "../../api";
import type {
  AgentHookConfig,
  AgentProfile,
  AgentProfileInput,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../../types";
import { Badge, Button, Field, Input, Select, Textarea, toast } from "../ui";

interface Props {
  open: boolean;
  mode: "edit" | "create" | "clone";
  sourceAgent: AgentProfile | null;
  defaultRoleKind?: "executor" | "orchestrator";
  runtimeConfigs: RuntimeView[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onClose: () => void;
  onSaved: (saved: AgentProfile, allAgents: AgentProfile[]) => void;
}

const MANDATORY_HOOK_DEFS: Array<{
  id: string;
  event: string;
  matcher: string;
  command: string;
}> = [
  { id: "zf-hook-pre-tool", event: "PreToolUse", matcher: "*", command: "zf hook pre-tool" },
  {
    id: "zf-hook-session-start",
    event: "SessionStart",
    matcher: "startup|resume|compact",
    command: "zf hook session-start",
  },
  { id: "zf-hook-stop", event: "Stop", matcher: "*", command: "zf hook stop" },
  { id: "zf-hook-post-tool", event: "PostToolUse", matcher: "*", command: "zf hook post-tool" },
];

export function InlineAgentDrawer({
  open,
  mode,
  sourceAgent,
  defaultRoleKind = "executor",
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  onClose,
  onSaved,
}: Props) {
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [roleKind, setRoleKind] = useState<"executor" | "orchestrator">(defaultRoleKind);
  const [runtimeId, setRuntimeId] = useState("");
  const [modelId, setModelId] = useState("");
  const [effort, setEffort] = useState("");
  const [skills, setSkills] = useState<string[]>(["zf-core"]);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-core"]);
  const [allowShell, setAllowShell] = useState(true);
  const [allowFileWrite, setAllowFileWrite] = useState(true);
  const [systemPrompt, setSystemPrompt] = useState("");
  const [saving, setSaving] = useState(false);

  const isCreating = mode === "create" || mode === "clone" || !sourceAgent;

  useEffect(() => {
    if (!open) return;
    if (mode === "edit" && sourceAgent) {
      setId(sourceAgent.id);
      setName(sourceAgent.name);
      setDescription(sourceAgent.description);
      setRoleKind(sourceAgent.role_kind === "orchestrator" ? "orchestrator" : "executor");
      setRuntimeId(sourceAgent.runtime_id ?? "");
      setModelId(sourceAgent.model_id ?? "");
      setEffort(sourceAgent.reasoning_effort ?? "");
      setSkills([...sourceAgent.skills]);
      setMcps(Array.from(new Set(["zeroflow-core", ...sourceAgent.mcps])));
      setAllowShell(sourceAgent.tools_policy.allow_shell);
      setAllowFileWrite(sourceAgent.tools_policy.allow_file_write);
      setSystemPrompt(sourceAgent.system_prompt);
    } else if (mode === "clone" && sourceAgent) {
      const baseSlug = sourceAgent.id.replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
      setId(`${baseSlug}-custom`);
      setName(`${sourceAgent.name} (自定义)`);
      setDescription(sourceAgent.description);
      setRoleKind(sourceAgent.role_kind === "orchestrator" ? "orchestrator" : "executor");
      setRuntimeId(sourceAgent.runtime_id ?? "");
      setModelId(sourceAgent.model_id ?? "");
      setEffort(sourceAgent.reasoning_effort ?? "");
      setSkills([...sourceAgent.skills]);
      setMcps(Array.from(new Set(["zeroflow-core", ...sourceAgent.mcps])));
      setAllowShell(sourceAgent.tools_policy.allow_shell);
      setAllowFileWrite(sourceAgent.tools_policy.allow_file_write);
      setSystemPrompt(sourceAgent.system_prompt);
    } else {
      setId("");
      setName("");
      setDescription("");
      setRoleKind(defaultRoleKind);
      setRuntimeId("");
      setModelId("");
      setEffort("");
      setSkills(defaultRoleKind === "orchestrator" ? ["zf-core", "zf-orchestrator"] : ["zf-core"]);
      setMcps(["zeroflow-core"]);
      setAllowShell(true);
      setAllowFileWrite(true);
      setSystemPrompt("# 角色职责\n\n");
    }
  }, [open, mode, sourceAgent, defaultRoleKind]);

  if (!open) return null;

  const boundRt = runtimeConfigs.find((r) => r.runtime_id === runtimeId) ?? null;
  const scannedModels = boundRt?.scan?.models ?? [];
  const effectiveModelObj =
    scannedModels.find((m) => m.id === modelId) ??
    scannedModels.find((m) => m.id === boundRt?.default_model) ??
    scannedModels[0] ??
    null;
  const supportedEfforts = effectiveModelObj?.supported_reasoning_efforts ?? [];

  const handleSave = async () => {
    const cleanId = id.trim();
    if (!cleanId) {
      toast.err("请填写 Agent ID");
      return;
    }
    setSaving(true);
    try {
      const hooks: AgentHookConfig[] = [
        ...MANDATORY_HOOK_DEFS.map((d) => ({
          id: d.id,
          kind: "builtin" as const,
          event: d.event,
          matcher: d.matcher,
          command: d.command,
          timeout_ms: null,
          enabled: true,
        })),
      ];
      const input: AgentProfileInput = {
        id: cleanId,
        name: name.trim() || cleanId,
        description: description.trim(),
        role_kind: roleKind,
        runtime_id: runtimeId || null,
        model_id: modelId || null,
        reasoning_effort: effort || null,
        skills,
        mcps: Array.from(new Set(["zeroflow-core", ...mcps])),
        hooks,
        cli_tools: ["zf"],
        tools_policy: {
          allow_shell: allowShell,
          allow_file_write: allowFileWrite,
          worktree_isolation: sourceAgent?.tools_policy.worktree_isolation ?? null,
          disallowed_tools: sourceAgent?.tools_policy.disallowed_tools ?? [],
        },
        env: sourceAgent?.env ?? {},
        system_prompt: systemPrompt,
      };
      const saved = await api.saveAgent(input);
      const nextAgents = await api.listAgents();
      toast.ok(`已保存 Agent「${saved.name}」`);
      onSaved(saved, nextAgents);
      onClose();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="zf-drawer-backdrop" onClick={onClose}>
      <aside
        className="zf-drawer-panel"
        role="dialog"
        aria-modal="true"
        aria-label="就地编辑 Agent 预设"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="zf-drawer-header">
          <div className="zf-drawer-title-group">
            <Bot size={15} />
            <strong>
              {mode === "edit"
                ? `编辑 Agent · ${sourceAgent?.name ?? ""}`
                : mode === "clone"
                ? `派生新 Agent · 基于 ${sourceAgent?.name ?? ""}`
                : "新建 Agent 预设"}
            </strong>
            {mode === "edit" && sourceAgent?.source === "builtin" && (
              <Badge variant="info">内置角色</Badge>
            )}
          </div>
          <Button variant="ghost" size="icon" aria-label="关闭抽屉" onClick={onClose}>
            <X size={15} />
          </Button>
        </div>

        <div className="zf-drawer-body">
          <div className="zf-form-grid-2">
            <Field label="Agent ID">
              <Input
                className="zf-mono"
                value={id}
                disabled={!isCreating}
                placeholder="rust-architect"
                onChange={(e) => setId(e.target.value)}
              />
            </Field>
            <Field label="显示名称">
              <Input
                value={name}
                placeholder="Rust 架构师"
                onChange={(e) => setName(e.target.value)}
              />
            </Field>
          </div>

          <div className="zf-form-grid-2">
            <Field label="职责角色">
              <Select
                value={roleKind}
                onChange={(e) =>
                  setRoleKind(e.target.value === "orchestrator" ? "orchestrator" : "executor")
                }
              >
                <option value="executor">执行者 (Executor)</option>
                <option value="orchestrator">编排者 (Orchestrator)</option>
              </Select>
            </Field>
            <Field label="一句话简介">
              <Input
                value={description}
                placeholder="例如：负责技术架构设计与边界评审"
                onChange={(e) => setDescription(e.target.value)}
              />
            </Field>
          </div>

          <div className="zf-form-grid-2">
            <Field label="默认 Runtime">
              <Select
                value={runtimeId}
                onChange={(e) => {
                  setRuntimeId(e.target.value);
                  setModelId("");
                  setEffort("");
                }}
              >
                <option value="">跟随项目/全局默认</option>
                {runtimeConfigs
                  .filter((r) => r.enabled || r.runtime_id === runtimeId)
                  .map((r) => (
                    <option key={r.runtime_id} value={r.runtime_id}>
                      {r.display_name} ({r.runtime_id})
                    </option>
                  ))}
              </Select>
            </Field>
            <Field label="默认模型">
              <Select
                value={modelId}
                disabled={!runtimeId}
                onChange={(e) => {
                  setModelId(e.target.value);
                  setEffort("");
                }}
              >
                <option value="">
                  跟随 Runtime{boundRt?.default_model ? ` (${boundRt.default_model})` : ""}
                </option>
                {modelId && !scannedModels.some((m) => m.id === modelId) && (
                  <option value={modelId}>{modelId}</option>
                )}
                {scannedModels.map((m) => (
                  <option key={m.id} value={m.id}>
                    {m.display_name}
                  </option>
                ))}
              </Select>
            </Field>
          </div>

          {supportedEfforts.length > 0 && (
            <Field label="思考等级">
              <Select value={effort} onChange={(e) => setEffort(e.target.value)}>
                <option value="">跟随默认</option>
                {supportedEfforts.map((lv) => (
                  <option key={lv} value={lv}>
                    {lv}
                  </option>
                ))}
              </Select>
            </Field>
          )}

          <Field label="附加 Skills" hint="zf-core 等内核协议技能自动启用">
            <div className="zf-studio-toggle-chips">
              {sharedSkills.map((sk) => {
                const active = skills.includes(sk.id);
                return (
                  <button
                    key={sk.id}
                    type="button"
                    className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                    onClick={() =>
                      setSkills((prev) =>
                        prev.includes(sk.id) ? prev.filter((x) => x !== sk.id) : [...prev, sk.id]
                      )
                    }
                  >
                    {active && <Check size={10} />}
                    <span>{sk.name}</span>
                  </button>
                );
              })}
            </div>
          </Field>

          <Field label="挂载 MCP">
            <div className="zf-studio-toggle-chips">
              {sharedMcps.map((mcp) => {
                const locked = mcp.id === "zeroflow-core";
                const active = locked || mcps.includes(mcp.id);
                return (
                  <button
                    key={mcp.id}
                    type="button"
                    className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                    onClick={() => {
                      if (locked) return;
                      setMcps((prev) =>
                        prev.includes(mcp.id) ? prev.filter((x) => x !== mcp.id) : [...prev, mcp.id]
                      );
                    }}
                  >
                    {locked ? <Lock size={10} /> : active ? <Check size={10} /> : null}
                    <span>{mcp.name}</span>
                  </button>
                );
              })}
            </div>
          </Field>

          <div style={{ display: "flex", gap: 18, fontSize: "var(--zf-text-xs)" }}>
            <label className="zf-studio-check-label">
              <input
                type="checkbox"
                checked={allowShell}
                onChange={(e) => setAllowShell(e.target.checked)}
              />
              <span>允许执行 Shell 命令</span>
            </label>
            <label className="zf-studio-check-label">
              <input
                type="checkbox"
                checked={allowFileWrite}
                onChange={(e) => setAllowFileWrite(e.target.checked)}
              />
              <span>允许修改工作区文件</span>
            </label>
          </div>

          <Field label="系统提示词 (System Prompt)">
            <Textarea
              rows={8}
              className="zf-mono"
              value={systemPrompt}
              placeholder="定义该 Agent 的工程角色、方法论约束与交付标准..."
              onChange={(e) => setSystemPrompt(e.target.value)}
            />
          </Field>
        </div>

        <div className="zf-drawer-footer">
          <Button variant="ghost" size="sm" onClick={onClose}>
            取消
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={saving || !id.trim()}
            onClick={() => void handleSave()}
          >
            {mode === "clone" ? <Copy size={13} /> : <Save size={13} />}
            {saving ? "保存中..." : mode === "clone" ? "保存并绑定新 Agent" : "保存并生效"}
          </Button>
        </div>
      </aside>
    </div>
  );
}
