import { useEffect, useState } from "react";
import { Bot, Check, Lock, Plus, RotateCcw, Save, Search, Trash2 } from "lucide-react";
import { api } from "../api";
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
  SegmentedControl,
  Select,
  Textarea,
  ToastBanner,
} from "../components/ui";
import type {
  AgentHookConfig,
  AgentProfile,
  AgentProfileInput,
  RuntimeStatus,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../types";

interface Props {
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onUpdated: (next: AgentProfile[]) => void;
}

const RUNTIME_STATUS_LABEL: Record<RuntimeStatus, string> = {
  ready: "就绪",
  need_login: "需登录",
  offline: "离线",
  disabled: "已禁用",
};

const MANDATORY_HOOK_DEFS: Array<{
  id: string;
  event: string;
  matcher: string;
  command: string;
}> = [
  {
    id: "protect-zeroflow-dir",
    event: "PreToolUse",
    matcher: "Edit|Write|Bash",
    command: "builtin://protect-zeroflow-dir",
  },
  {
    id: "block-native-subagent-and-ask",
    event: "PreToolUse",
    matcher: "Agent|Task|AskUserQuestion",
    command: "builtin://block-native-subagent-and-ask",
  },
  {
    id: "stop-deliverable-guard",
    event: "Stop",
    matcher: "*",
    command: "builtin://stop-deliverable-guard",
  },
];

const MANDATORY_HOOK_IDS = new Set(MANDATORY_HOOK_DEFS.map((h) => h.id));

function parseCommaList(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(",")) {
    const trimmed = part.trim();
    if (trimmed && !seen.has(trimmed)) {
      seen.add(trimmed);
      out.push(trimmed);
    }
  }
  return out;
}

function buildBuiltinHookConfig(id: string, enabled = true): AgentHookConfig {
  const found = MANDATORY_HOOK_DEFS.find((h) => h.id === id);
  if (found) {
    return {
      id: found.id,
      kind: "builtin",
      event: found.event,
      matcher: found.matcher,
      command: found.command,
      timeout_ms: null,
      enabled: true,
    };
  }
  return {
    id,
    kind: "builtin",
    event: "PostToolUse",
    matcher: "*",
    command: `builtin://${id}`,
    timeout_ms: null,
    enabled,
  };
}

export function AgentsView({
  agents,
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  onUpdated,
}: Props) {
  const [selectedId, setSelectedId] = useState<string>(agents[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [query, setQuery] = useState("");
  const [tab, setTab] = useState<"basic" | "skills" | "mcps" | "cli" | "hooks" | "prompt">("basic");
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState<{ tone: "ok" | "err" | "info"; text: string } | null>(null);

  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [roleKind, setRoleKind] = useState("executor");
  const [runtimeId, setRuntimeId] = useState("");
  const [modelId, setModelId] = useState("");
  const [reasoningEffort, setReasoningEffort] = useState("");
  const [allowShell, setAllowShell] = useState(true);
  const [allowFileWrite, setAllowFileWrite] = useState(true);
  const [worktreeIsolation, setWorktreeIsolation] = useState("");
  const [disallowedText, setDisallowedText] = useState("");
  const [skills, setSkills] = useState<string[]>([]);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-core"]);
  const [auditEnabled, setAuditEnabled] = useState(true);
  const [customHooks, setCustomHooks] = useState<AgentHookConfig[]>([]);
  const [cliText, setCliText] = useState("");
  const [envPairs, setEnvPairs] = useState<Array<{ key: string; value: string }>>([]);
  const [systemPrompt, setSystemPrompt] = useState("");

  const selected = agents.find((a) => a.id === selectedId) ?? agents[0] ?? null;

  useEffect(() => {
    if (isNew || !selected) return;
    setId(selected.id);
    setName(selected.name);
    setDescription(selected.description);
    setRoleKind(selected.role_kind);
    setRuntimeId(selected.runtime_id ?? "");
    setModelId(selected.model_id ?? "");
    setReasoningEffort(selected.reasoning_effort ?? "");
    setAllowShell(selected.tools_policy.allow_shell);
    setAllowFileWrite(selected.tools_policy.allow_file_write);
    setWorktreeIsolation(selected.tools_policy.worktree_isolation ?? "");
    setDisallowedText(selected.tools_policy.disallowed_tools.join(", "));
    setSkills([...selected.skills]);
    setMcps(Array.from(new Set(["zeroflow-core", ...selected.mcps])));
    const auditHook = selected.hooks.find((h) => h.id === "audit-and-telemetry");
    setAuditEnabled(auditHook ? auditHook.enabled : true);
    setCustomHooks(
      selected.hooks
        .filter((h) => h.kind === "command" || (!MANDATORY_HOOK_IDS.has(h.id) && h.id !== "audit-and-telemetry"))
        .map((h) => ({ ...h }))
    );
    setCliText(selected.cli_tools.filter((c) => c !== "zf").join(", "));
    setEnvPairs(Object.entries(selected.env).map(([key, value]) => ({ key, value })));
    setSystemPrompt(selected.system_prompt);
  }, [selected?.id, selected?.updated_at, isNew]);

  const handleStartCreate = () => {
    setIsNew(true);
    setId("");
    setName("");
    setDescription("");
    setRoleKind("executor");
    setRuntimeId("");
    setModelId("");
    setReasoningEffort("");
    setAllowShell(true);
    setAllowFileWrite(true);
    setWorktreeIsolation("");
    setDisallowedText("");
    setSkills(["zf-artifact-protocol"]);
    setMcps(["zeroflow-core"]);
    setAuditEnabled(true);
    setCustomHooks([]);
    setCliText("");
    setEnvPairs([]);
    setSystemPrompt("# Agent\n\n");
    setTab("basic");
  };

  const boundRt = runtimeConfigs.find((r) => r.runtime_id === runtimeId) ?? null;
  const scannedModels = boundRt?.scan?.models ?? [];
  const hasMissingModelFallback = Boolean(modelId && !scannedModels.some((m) => m.id === modelId));
  const selectedModelObj = scannedModels.find((m) => m.id === modelId) ?? null;
  const defaultModelObj =
    scannedModels.find((m) => m.id === boundRt?.default_model) ??
    scannedModels.find((m) => m.is_default) ??
    scannedModels[0] ??
    null;
  const effectiveModelObj = selectedModelObj ?? defaultModelObj;
  const supportedEfforts = effectiveModelObj?.supported_reasoning_efforts ?? [];

  const filteredAgents = agents.filter((a) => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      a.id.toLowerCase().includes(q) ||
      a.name.toLowerCase().includes(q) ||
      a.description.toLowerCase().includes(q)
    );
  });

  const toggleSkill = (sid: string) => {
    setSkills((prev) => (prev.includes(sid) ? prev.filter((x) => x !== sid) : [...prev, sid]));
  };

  const toggleMcp = (mid: string) => {
    if (mid === "zeroflow-core") return;
    setMcps((prev) => (prev.includes(mid) ? prev.filter((x) => x !== mid) : [...prev, mid]));
  };

  const handleSave = async () => {
    const cleanId = id.trim();
    if (!cleanId) {
      setNotice({ tone: "err", text: "请填写 ID" });
      return;
    }
    setSaving(true);
    setNotice(null);
    try {
      const env: Record<string, string> = {};
      for (const row of envPairs) {
        const k = row.key.trim();
        if (k) env[k] = row.value;
      }
      const hooks: AgentHookConfig[] = [
        ...MANDATORY_HOOK_DEFS.map((d) => buildBuiltinHookConfig(d.id, true)),
        ...(auditEnabled ? [buildBuiltinHookConfig("audit-and-telemetry", true)] : []),
        ...customHooks.filter((h) => h.id.trim() || h.command.trim()),
      ];
      const cliTools = Array.from(new Set(["zf", ...parseCommaList(cliText)]));
      const input: AgentProfileInput = {
        id: cleanId,
        name: name.trim() || cleanId,
        description: description.trim(),
        role_kind: roleKind,
        runtime_id: runtimeId || null,
        model_id: modelId || null,
        reasoning_effort: reasoningEffort || null,
        skills,
        mcps: Array.from(new Set(["zeroflow-core", ...mcps])),
        hooks,
        cli_tools: cliTools,
        tools_policy: {
          allow_shell: allowShell,
          allow_file_write: allowFileWrite,
          worktree_isolation: worktreeIsolation || null,
          disallowed_tools: parseCommaList(disallowedText),
        },
        env,
        system_prompt: systemPrompt,
      };
      const saved = await api.saveAgent(input);
      const next = await api.listAgents();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      setNotice({ tone: "ok", text: `已保存 ${saved.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  const handleResetBuiltin = async () => {
    if (!selected || selected.source !== "builtin") return;
    setSaving(true);
    setNotice(null);
    try {
      const restored = await api.resetBuiltinAgent(selected.id);
      const next = await api.listAgents();
      onUpdated(next);
      setSelectedId(restored.id);
      setNotice({ tone: "ok", text: `已重置 ${restored.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async () => {
    if (!selected || selected.source === "builtin") return;
    setSaving(true);
    setNotice(null);
    try {
      await api.deleteAgent(selected.id);
      const next = await api.listAgents();
      onUpdated(next);
      setSelectedId(next[0]?.id ?? "");
      setNotice({ tone: "ok", text: `已删除 ${selected.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    } finally {
      setSaving(false);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Bot size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">Agents</h2>
          <Badge variant="neutral" className="zf-tabular">
            {agents.length}
          </Badge>
        </div>

        <Button variant="primary" size="sm" onClick={handleStartCreate}>
          <Plus size={14} /> 新建
        </Button>
      </div>

      {notice && (
        <ToastBanner tone={notice.tone} onClose={() => setNotice(null)}>
          {notice.text}
        </ToastBanner>
      )}

      <div className="zf-config-split">
        <Panel>
          <PanelHeader title="Agents" icon={<Bot size={14} />} />
          <PanelBody>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="筛选..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />

            {filteredAgents.length === 0 ? (
              <EmptyState icon={<Bot size={16} />} title="暂无 Agent" />
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {filteredAgents.map((a) => {
                  const isSelected = !isNew && selected?.id === a.id;
                  return (
                    <Card
                      key={a.id}
                      variant="interactive"
                      selected={isSelected}
                      padding="sm"
                      onClick={() => {
                        setIsNew(false);
                        setSelectedId(a.id);
                      }}
                      style={{ display: "flex", flexDirection: "column", gap: 6 }}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                        <strong style={{ fontSize: "var(--zf-text-sm)" }}>{a.name}</strong>
                        <div style={{ display: "inline-flex", gap: 4 }}>
                          <Badge variant={a.role_kind === "orchestrator" ? "accent" : "neutral"}>
                            {a.role_kind}
                          </Badge>
                          <Badge variant={a.source === "builtin" ? "ok" : "warn"}>
                            {a.source}
                          </Badge>
                        </div>
                      </div>

                      <div className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                        {a.id}
                      </div>

                      {(a.runtime_id || a.model_id || a.reasoning_effort) && (
                        <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                          {a.runtime_id && (
                            <Badge variant="neutral" mono>
                              {a.runtime_id}
                            </Badge>
                          )}
                          {a.model_id && (
                            <Badge variant="neutral" mono>
                              {a.model_id}
                            </Badge>
                          )}
                          {a.reasoning_effort && (
                            <Badge variant="accent" mono>
                              {a.reasoning_effort}
                            </Badge>
                          )}
                        </div>
                      )}
                    </Card>
                  );
                })}
              </div>
            )}
          </PanelBody>
        </Panel>

        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState icon={<Bot size={18} />} title="选择或新建 Agent" />
            </PanelBody>
          ) : (
            <>
              <PanelHeader>
                <SegmentedControl<"basic" | "skills" | "mcps" | "cli" | "hooks" | "prompt">
                  fullWidth
                  value={tab}
                  onChange={setTab}
                  options={[
                    { value: "basic", label: "基础" },
                    { value: "skills", label: "Skills", count: skills.length },
                    { value: "mcps", label: "MCP", count: mcps.length },
                    { value: "cli", label: "CLI" },
                    { value: "hooks", label: "Hooks" },
                    { value: "prompt", label: "提示词" },
                  ]}
                />
              </PanelHeader>

              <PanelBody>
                {tab === "basic" && (
                  <>
                    <div className="zf-form-grid-2">
                      <Field label="ID">
                        <Input
                          value={id}
                          disabled={!isNew}
                          placeholder="rust-architect"
                          onChange={(e) => setId(e.target.value)}
                        />
                      </Field>

                      <Field label="名称">
                        <Input
                          value={name}
                          placeholder="Rust 架构师"
                          onChange={(e) => setName(e.target.value)}
                        />
                      </Field>
                    </div>

                    <div className="zf-form-grid-2">
                      <Field label="角色">
                        <Select value={roleKind} onChange={(e) => setRoleKind(e.target.value)}>
                          <option value="executor">执行者</option>
                          <option value="orchestrator">编排者</option>
                        </Select>
                      </Field>

                      <Field label="描述">
                        <Input
                          value={description}
                          onChange={(e) => setDescription(e.target.value)}
                        />
                      </Field>
                    </div>

                    <div className="zf-form-grid-2">
                      <Field label="Runtime">
                        <Select
                          value={runtimeId}
                          onChange={(e) => {
                            setRuntimeId(e.target.value);
                            setModelId("");
                            setReasoningEffort("");
                          }}
                        >
                          <option value="">跟随默认</option>
                          {runtimeConfigs.map((rt) => (
                            <option key={rt.runtime_id} value={rt.runtime_id}>
                              {rt.display_name} · {RUNTIME_STATUS_LABEL[rt.status]}
                            </option>
                          ))}
                        </Select>
                      </Field>

                      <Field label="模型">
                        <Select
                          value={modelId}
                          disabled={!runtimeId}
                          onChange={(e) => {
                            setModelId(e.target.value);
                            setReasoningEffort("");
                          }}
                        >
                          <option value="">
                            跟随 Runtime 默认{boundRt?.default_model ? ` (${boundRt.default_model})` : ""}
                          </option>
                          {hasMissingModelFallback && <option value={modelId}>{modelId}</option>}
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
                        <Select
                          value={reasoningEffort}
                          onChange={(e) => setReasoningEffort(e.target.value)}
                        >
                          <option value="">跟随默认</option>
                          {supportedEfforts.map((eff) => (
                            <option key={eff} value={eff}>
                              {eff}
                              {effectiveModelObj?.default_reasoning_effort === eff ? " (默认)" : ""}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    )}

                    <div className="zf-form-grid-2">
                      <Field label="Worktree">
                        <Select
                          value={worktreeIsolation}
                          onChange={(e) => setWorktreeIsolation(e.target.value)}
                        >
                          <option value="">默认</option>
                          <option value="isolated">隔离</option>
                          <option value="shared">共享</option>
                        </Select>
                      </Field>

                      <Field label="禁用工具">
                        <Input
                          value={disallowedText}
                          placeholder="逗号分隔"
                          onChange={(e) => setDisallowedText(e.target.value)}
                        />
                      </Field>
                    </div>

                    <div style={{ display: "flex", gap: 18, flexWrap: "wrap", fontSize: "var(--zf-text-xs)" }}>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                        <input
                          type="checkbox"
                          checked={allowShell}
                          onChange={(e) => setAllowShell(e.target.checked)}
                        />
                        允许 Shell
                      </label>
                      <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                        <input
                          type="checkbox"
                          checked={allowFileWrite}
                          onChange={(e) => setAllowFileWrite(e.target.checked)}
                        />
                        允许写文件
                      </label>
                    </div>
                  </>
                )}

                {tab === "skills" && (
                  sharedSkills.length === 0 ? (
                    <EmptyState title="暂无 Skill" />
                  ) : (
                    <div className="zf-picker-grid">
                      {sharedSkills.map((sk) => {
                        const checked = skills.includes(sk.id);
                        return (
                          <button
                            key={sk.id}
                            type="button"
                            className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                            onClick={() => toggleSkill(sk.id)}
                          >
                            <span
                              style={{
                                width: 16,
                                height: 16,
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
                              {checked && <Check size={11} />}
                            </span>
                            <span style={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 0 }}>
                              <strong style={{ fontSize: "var(--zf-text-xs)" }}>{sk.name}</strong>
                              <code className="zf-mono" style={{ fontSize: "10.5px", color: "var(--zf-text-muted)" }}>
                                {sk.id}
                              </code>
                              {sk.description && (
                                <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-secondary)" }}>
                                  {sk.description}
                                </span>
                              )}
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  )
                )}

                {tab === "mcps" && (
                  <div className="zf-picker-grid">
                    {sharedMcps.map((mcp) => {
                      const locked = mcp.id === "zeroflow-core";
                      const checked = locked || mcps.includes(mcp.id);
                      return (
                        <button
                          key={mcp.id}
                          type="button"
                          className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                          onClick={() => toggleMcp(mcp.id)}
                          style={locked ? { cursor: "default" } : undefined}
                        >
                          <span
                            style={{
                              width: 16,
                              height: 16,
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
                            {locked ? <Lock size={10} /> : checked ? <Check size={11} /> : null}
                          </span>
                          <span style={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 0 }}>
                            <span style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                              <strong style={{ fontSize: "var(--zf-text-xs)" }}>{mcp.name}</strong>
                              <Badge variant="accent" mono>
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
                )}

                {tab === "cli" && (
                  <>
                    <Field label="CLI 工具">
                      <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                        <Badge variant="ok" mono>
                          <Lock size={10} /> zf
                        </Badge>
                        <div style={{ flex: 1 }}>
                          <Input
                            value={cliText}
                            placeholder="git, cargo, npm"
                            onChange={(e) => setCliText(e.target.value)}
                          />
                        </div>
                      </div>
                    </Field>

                    <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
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
                            onClick={() => setEnvPairs((prev) => prev.filter((_, i) => i !== idx))}
                          >
                            <Trash2 size={13} />
                          </Button>
                        </div>
                      ))}
                    </div>
                  </>
                )}

                {tab === "hooks" && (
                  <>
                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      {MANDATORY_HOOK_DEFS.map((h) => (
                        <div
                          key={h.id}
                          className="zf-hook-row"
                          style={{
                            flexDirection: "row",
                            alignItems: "center",
                            justifyContent: "space-between",
                            padding: "8px 10px",
                          }}
                        >
                          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                            <Lock size={12} style={{ color: "var(--zf-ok)" }} />
                            <strong className="zf-mono" style={{ fontSize: "var(--zf-text-xs)" }}>
                              {h.id}
                            </strong>
                            <Badge variant="neutral" mono>
                              {h.event}
                            </Badge>
                          </span>
                          <Badge variant="ok">内置</Badge>
                        </div>
                      ))}

                      <label style={{ display: "inline-flex", alignItems: "center", gap: 8, fontSize: "var(--zf-text-xs)", paddingTop: 4 }}>
                        <input
                          type="checkbox"
                          checked={auditEnabled}
                          onChange={(e) => setAuditEnabled(e.target.checked)}
                        />
                        审计日志 (<code className="zf-inline-code">audit-and-telemetry</code>)
                      </label>
                    </div>

                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                        paddingTop: 10,
                        borderTop: "1px solid var(--zf-border-subtle)",
                      }}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                        <strong style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                          自定义 Hooks ({customHooks.length})
                        </strong>
                        <Button
                          variant="outline"
                          size="xs"
                          onClick={() =>
                            setCustomHooks((prev) => [
                              ...prev,
                              {
                                id: `hook-${prev.length + 1}`,
                                kind: "command",
                                event: "PostToolUse",
                                matcher: "Edit|Write",
                                command: "",
                                timeout_ms: 15000,
                                enabled: true,
                              },
                            ])
                          }
                        >
                          <Plus size={12} /> 添加
                        </Button>
                      </div>

                      {customHooks.map((hk, idx) => (
                        <div key={`${hk.id}-${idx}`} className="zf-hook-row">
                          <div className="zf-form-grid-2">
                            <Field label="ID">
                              <Input
                                value={hk.id}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((row, i) => (i === idx ? { ...row, id: e.target.value } : row))
                                  )
                                }
                              />
                            </Field>
                            <Field label="事件">
                              <Select
                                value={hk.event}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((row, i) => (i === idx ? { ...row, event: e.target.value } : row))
                                  )
                                }
                              >
                                <option value="PreToolUse">PreToolUse</option>
                                <option value="PostToolUse">PostToolUse</option>
                                <option value="Stop">Stop</option>
                              </Select>
                            </Field>
                          </div>

                          <div className="zf-form-grid-2">
                            <Field label="Matcher">
                              <Input
                                value={hk.matcher}
                                placeholder="Edit|Write"
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((row, i) => (i === idx ? { ...row, matcher: e.target.value } : row))
                                  )
                                }
                              />
                            </Field>
                            <Field label="超时 (ms)">
                              <Input
                                type="number"
                                value={hk.timeout_ms ?? 15000}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((row, i) =>
                                      i === idx
                                        ? { ...row, timeout_ms: Number(e.target.value) || null }
                                        : row
                                    )
                                  )
                                }
                              />
                            </Field>
                          </div>

                          <Field label="命令">
                            <Input
                              value={hk.command}
                              placeholder="cargo fmt --check"
                              onChange={(e) =>
                                setCustomHooks((prev) =>
                                  prev.map((row, i) => (i === idx ? { ...row, command: e.target.value } : row))
                                )
                              }
                            />
                          </Field>

                          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--zf-text-xs)" }}>
                              <input
                                type="checkbox"
                                checked={hk.enabled}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((row, i) => (i === idx ? { ...row, enabled: e.target.checked } : row))
                                  )
                                }
                              />
                              启用
                            </label>
                            <Button
                              variant="ghost"
                              size="xs"
                              onClick={() => setCustomHooks((prev) => prev.filter((_, i) => i !== idx))}
                            >
                              <Trash2 size={12} /> 删除
                            </Button>
                          </div>
                        </div>
                      ))}
                    </div>
                  </>
                )}

                {tab === "prompt" && (
                  <Textarea
                    className="zf-mono"
                    style={{ flex: 1, minHeight: 340, fontSize: 12 }}
                    value={systemPrompt}
                    onChange={(e) => setSystemPrompt(e.target.value)}
                  />
                )}
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "flex", gap: 8 }}>
                  {!isNew && selected?.source === "builtin" && (
                    <Button
                      variant="outline"
                      size="sm"
                      disabled={saving}
                      onClick={() => void handleResetBuiltin()}
                    >
                      <RotateCcw size={14} /> 重置默认
                    </Button>
                  )}

                  {!isNew && selected?.source !== "builtin" && (
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={saving}
                      onClick={() => void handleDelete()}
                    >
                      <Trash2 size={14} /> 删除
                    </Button>
                  )}
                </div>

                <Button variant="primary" size="sm" disabled={saving} onClick={() => void handleSave()}>
                  <Save size={14} /> {saving ? "保存中..." : "保存"}
                </Button>
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>
    </div>
  );
}
