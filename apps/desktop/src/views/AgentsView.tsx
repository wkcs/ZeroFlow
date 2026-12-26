import { useEffect, useState } from "react";
import {
  Bot,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Lock,
  Plus,
  RotateCcw,
  Save,
  Search,
  Shield,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import { isReadonlyPluginAgent, splitNamespacedId } from "../components/studio/studioModel";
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
  Textarea,
  toast,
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
  const [sourceFilter, setSourceFilter] = useState<"all" | "custom" | "builtin" | "plugin">("all");
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [saving, setSaving] = useState(false);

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
        .filter(
          (h) =>
            h.kind === "command" ||
            (!MANDATORY_HOOK_IDS.has(h.id) && h.id !== "audit-and-telemetry")
        )
        .map((h) => ({ ...h }))
    );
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
    setSkills(["zf-core"]);
    setMcps(["zeroflow-core"]);
    setAuditEnabled(true);
    setCustomHooks([]);
    setEnvPairs([]);
    setSystemPrompt("# 角色职责与交付准则\n\n");
    setShowAdvanced(false);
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

  const isPluginReadonly = !isNew && isReadonlyPluginAgent(selected);

  const filteredAgents = agents.filter((a) => {
    if (sourceFilter === "plugin" && !isReadonlyPluginAgent(a)) return false;
    if (sourceFilter === "builtin" && a.source !== "builtin") return false;
    if (sourceFilter === "custom" && (a.source === "builtin" || isReadonlyPluginAgent(a))) return false;
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      a.id.toLowerCase().includes(q) ||
      a.name.toLowerCase().includes(q) ||
      a.description.toLowerCase().includes(q) ||
      (a.plugin_id ?? "").toLowerCase().includes(q)
    );
  });

  const handleForkPluginAgent = () => {
    if (!selected) return;
    const { localId } = splitNamespacedId(selected.id);
    const baseSlug = (localId || selected.id).replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
    setIsNew(true);
    setId(`${baseSlug}-custom`);
    setName(`${selected.name} (自定义)`);
    setDescription(selected.description);
    setRoleKind(selected.role_kind);
    setRuntimeId(selected.runtime_id ?? "");
    setModelId(selected.model_id ?? "");
    setReasoningEffort(selected.reasoning_effort ?? "");
    setAllowShell(selected.tools_policy.allow_shell);
    setAllowFileWrite(selected.tools_policy.allow_file_write);
    setWorktreeIsolation(selected.tools_policy.worktree_isolation ?? "");
    setDisallowedText(selected.tools_policy.disallowed_tools.join(", "));
    setSkills(selected.skills.filter((s) => !s.includes(":")));
    setMcps(Array.from(new Set(["zeroflow-core", ...selected.mcps.filter((m) => !m.includes(":"))])));
    setAuditEnabled(true);
    setCustomHooks(
      selected.hooks.filter((h) => h.kind === "command").map((h) => ({ ...h }))
    );
    setEnvPairs(Object.entries(selected.env).map(([key, value]) => ({ key, value })));
    setSystemPrompt(selected.system_prompt);
    toast.info(`已基于「${selected.id}」创建自定义草稿，请确认 ID 后保存`);
  };

  const handleSave = async () => {
    if (isPluginReadonly) {
      toast.err("插件导入的智能体为只读，请先派生为自定义角色");
      return;
    }
    const cleanId = id.trim();
    if (!cleanId) {
      toast.err("请填写 Agent ID");
      return;
    }
    if (isNew && cleanId.includes(":")) {
      toast.err("自定义智能体 ID 不能包含 `:`（保留给资产插件命名空间）");
      return;
    }
    setSaving(true);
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
        cli_tools: ["zf"],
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
      toast.ok(`已保存 Agent「${saved.name}」`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleResetBuiltin = async () => {
    if (!selected || selected.source !== "builtin") return;
    setSaving(true);
    try {
      const restored = await api.resetBuiltinAgent(selected.id);
      const next = await api.listAgents();
      onUpdated(next);
      setSelectedId(restored.id);
      toast.ok(`已重置内置角色 ${restored.id}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async () => {
    if (!selected || selected.source === "builtin" || isReadonlyPluginAgent(selected)) return;
    setSaving(true);
    try {
      await api.deleteAgent(selected.id);
      const next = await api.listAgents();
      onUpdated(next);
      setSelectedId(next[0]?.id ?? "");
      toast.ok(`已删除 ${selected.id}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Bot size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">Agent 角色预设</h2>
          <Badge variant="neutral" className="zf-tabular">
            {agents.length}
          </Badge>
        </div>

        <Button variant="primary" size="sm" onClick={handleStartCreate}>
          <Plus size={14} /> 新建角色
        </Button>
      </div>

      <div className="zf-config-split">
        <Panel>
          <PanelHeader title="角色列表" icon={<Bot size={14} />} />
          <PanelBody>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="搜索角色名称、ID 或插件命名空间..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
              {(
                [
                  { id: "all", label: "全部" },
                  { id: "plugin", label: "插件导入" },
                  { id: "builtin", label: "核心内置" },
                  { id: "custom", label: "自定义" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className={`zf-studio-toggle-chip ${sourceFilter === opt.id ? "is-active" : ""}`.trim()}
                  onClick={() => setSourceFilter(opt.id)}
                >
                  {opt.label}
                </button>
              ))}
            </div>

            {filteredAgents.length === 0 ? (
              <EmptyState icon={<Bot size={16} />} title="暂无匹配 Agent" />
            ) : (
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {filteredAgents.map((a) => {
                  const isSelected = !isNew && selected?.id === a.id;
                  const isPlugin = isReadonlyPluginAgent(a);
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
                            {a.role_kind === "orchestrator" ? "编排" : "执行"}
                          </Badge>
                          {isPlugin ? (
                            <Badge variant="info">
                              <Lock size={9} /> {a.plugin_id ?? "插件"}
                            </Badge>
                          ) : (
                            <Badge variant={a.source === "builtin" ? "ok" : "warn"}>
                              {a.source === "builtin" ? "内置" : "自定义"}
                            </Badge>
                          )}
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
              <EmptyState icon={<Bot size={18} />} title="选择或新建 Agent 角色" />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={isNew ? "新建 Agent 角色预设" : `${selected?.name ?? id} (${selected?.id ?? id})`}
                icon={<Bot size={14} />}
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <Badge variant="ok">
                      <Shield size={10} /> 内核必启安全基线已就绪
                    </Badge>
                  </div>
                }
              />

              {/* v4.0 单页渐进式表单（插件导入智能体全只读锁定） */}
              <PanelBody style={{ gap: 16 }}>
                {isPluginReadonly && selected && (
                  <div className="zf-asset-readonly-banner">
                    <div style={{ display: "flex", alignItems: "flex-start", gap: 6 }}>
                      <Lock size={13} style={{ flexShrink: 0, marginTop: 2 }} />
                      <span>
                        此智能体来自资产插件 <code className="zf-inline-code">{selected.plugin_id ?? "plugin"}</code>
                        （命名空间 <code className="zf-inline-code">{selected.id}</code>），不可直接编辑或单独删除。如需定制，请点击「派生为自定义智能体」。
                      </span>
                    </div>
                    <Button variant="secondary" size="xs" onClick={handleForkPluginAgent}>
                      <Copy size={12} /> 派生为自定义智能体
                    </Button>
                  </div>
                )}
                <fieldset
                  disabled={isPluginReadonly}
                  style={{ border: "none", padding: 0, margin: 0, minWidth: 0, display: "flex", flexDirection: "column", gap: 16 }}
                >
                <section className="zf-agent-form-block">
                  <div className="zf-agent-form-block-title">身份与执行模型</div>
                  <div className="zf-form-grid-2">
                    <Field label="角色 ID">
                      <Input
                        className="zf-mono"
                        value={id}
                        disabled={!isNew}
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
                    <Field label="角色职责">
                      <Select value={roleKind} onChange={(e) => setRoleKind(e.target.value)}>
                        <option value="executor">执行者（负责节点具体工程任务）</option>
                        <option value="orchestrator">编排者（负责监督与动态路由）</option>
                      </Select>
                    </Field>
                    <Field label="简介">
                      <Input
                        value={description}
                        placeholder="一句话描述该角色的专长"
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
                          setReasoningEffort("");
                        }}
                      >
                        <option value="">跟随项目 / 全局默认</option>
                        {runtimeConfigs
                          .filter((rt) => rt.enabled || rt.runtime_id === runtimeId)
                          .map((rt) => (
                            <option
                              key={rt.runtime_id}
                              value={rt.runtime_id}
                              disabled={!rt.enabled}
                            >
                              {rt.display_name} · {RUNTIME_STATUS_LABEL[rt.status]}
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
                        <option value="">跟随模型默认</option>
                        {supportedEfforts.map((eff) => (
                          <option key={eff} value={eff}>
                            {eff}
                            {effectiveModelObj?.default_reasoning_effort === eff ? " (默认)" : ""}
                          </option>
                        ))}
                      </Select>
                    </Field>
                  )}
                </section>

                <section className="zf-agent-form-block">
                  <div className="zf-agent-form-block-title">能力包（Skills 与 MCP）</div>
                  <Field label={`已启用 Skills (${skills.length})`} hint="zf-core 与编排协议技能由内核自动注入">
                    <div className="zf-studio-toggle-chips">
                      {sharedSkills.map((sk) => {
                        const checked = skills.includes(sk.id);
                        return (
                          <button
                            key={sk.id}
                            type="button"
                            className={`zf-studio-toggle-chip ${checked ? "is-active" : ""}`.trim()}
                            onClick={() =>
                              setSkills((prev) =>
                                prev.includes(sk.id)
                                  ? prev.filter((x) => x !== sk.id)
                                  : [...prev, sk.id]
                              )
                            }
                          >
                            {checked && <Check size={10} />}
                            <span>{sk.name}</span>
                          </button>
                        );
                      })}
                    </div>
                  </Field>

                  <Field label={`已挂载 MCP (${mcps.length})`}>
                    <div className="zf-studio-toggle-chips">
                      {sharedMcps.map((m) => {
                        const locked = m.id === "zeroflow-core";
                        const checked = locked || mcps.includes(m.id);
                        return (
                          <button
                            key={m.id}
                            type="button"
                            className={`zf-studio-toggle-chip ${checked ? "is-active" : ""}`.trim()}
                            onClick={() => {
                              if (locked) return;
                              setMcps((prev) =>
                                prev.includes(m.id)
                                  ? prev.filter((x) => x !== m.id)
                                  : [...prev, m.id]
                              );
                            }}
                          >
                            {locked ? <Lock size={10} /> : checked ? <Check size={10} /> : null}
                            <span>{m.name}</span>
                          </button>
                        );
                      })}
                    </div>
                  </Field>
                </section>

                <section className="zf-agent-form-block">
                  <div className="zf-agent-form-block-title">系统提示词 (System Prompt)</div>
                  <Textarea
                    rows={8}
                    className="zf-mono"
                    value={systemPrompt}
                    placeholder="定义该角色的工程方法论、交付标准与严守边界..."
                    onChange={(e) => setSystemPrompt(e.target.value)}
                  />
                </section>

                <section className="zf-agent-form-block">
                  <button
                    type="button"
                    className="zf-inline-disclosure-btn"
                    onClick={() => setShowAdvanced((prev) => !prev)}
                  >
                    {showAdvanced ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    <span>
                      高级权限、自定义 Hooks 与环境变量
                      {customHooks.length + envPairs.length > 0
                        ? ` (${customHooks.length} Hooks · ${envPairs.length} Env)`
                        : ""}
                    </span>
                  </button>

                  {showAdvanced && (
                    <div style={{ display: "flex", flexDirection: "column", gap: 12, marginTop: 10 }}>
                      <div style={{ display: "flex", gap: 18, flexWrap: "wrap", fontSize: "var(--zf-text-xs)" }}>
                        <label className="zf-studio-check-label">
                          <input
                            type="checkbox"
                            checked={allowShell}
                            onChange={(e) => setAllowShell(e.target.checked)}
                          />
                          <span>允许执行 Shell</span>
                        </label>
                        <label className="zf-studio-check-label">
                          <input
                            type="checkbox"
                            checked={allowFileWrite}
                            onChange={(e) => setAllowFileWrite(e.target.checked)}
                          />
                          <span>允许写文件</span>
                        </label>
                        <label className="zf-studio-check-label">
                          <input
                            type="checkbox"
                            checked={auditEnabled}
                            onChange={(e) => setAuditEnabled(e.target.checked)}
                          />
                          <span>启用工具审计遥测</span>
                        </label>
                      </div>

                      <div className="zf-form-grid-2">
                        <Field label="Worktree 策略">
                          <Select
                            value={worktreeIsolation}
                            onChange={(e) => setWorktreeIsolation(e.target.value)}
                          >
                            <option value="">跟随节点与项目设置</option>
                            <option value="isolated">强制独立隔离</option>
                            <option value="shared">共享工作区</option>
                          </Select>
                        </Field>
                        <Field label="禁用工具黑名单" hint="逗号分隔">
                          <Input
                            className="zf-mono"
                            value={disallowedText}
                            placeholder="例如：AskUserQuestion"
                            onChange={(e) => setDisallowedText(e.target.value)}
                          />
                        </Field>
                      </div>

                      <Field label={`自定义 Command Hooks (${customHooks.length})`}>
                        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                          {customHooks.map((h, idx) => (
                            <div key={idx} className="zf-kv-row" style={{ gridTemplateColumns: "110px 1fr 1fr auto" }}>
                              <Select
                                value={h.event}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, event: e.target.value } : item
                                    )
                                  )
                                }
                              >
                                <option value="PreToolUse">PreToolUse</option>
                                <option value="PostToolUse">PostToolUse</option>
                                <option value="Stop">Stop</option>
                              </Select>
                              <Input
                                className="zf-mono"
                                placeholder="matcher (*)"
                                value={h.matcher}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, matcher: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              <Input
                                className="zf-mono"
                                placeholder="shell command"
                                value={h.command}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, command: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              <Button
                                variant="ghost"
                                size="icon"
                                onClick={() =>
                                  setCustomHooks((prev) => prev.filter((_, i) => i !== idx))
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
                                setCustomHooks((prev) => [
                                  ...prev,
                                  {
                                    id: `custom-hook-${prev.length + 1}`,
                                    kind: "command",
                                    event: "PostToolUse",
                                    matcher: "*",
                                    command: "",
                                    timeout_ms: 10000,
                                    enabled: true,
                                  },
                                ])
                              }
                            >
                              <Plus size={12} /> 添加 Hook
                            </Button>
                          </div>
                        </div>
                      </Field>

                      <Field label={`角色专属环境变量 (${envPairs.length})`}>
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
                              <Plus size={12} /> 添加变量
                            </Button>
                          </div>
                        </div>
                      </Field>
                    </div>
                  )}
                </section>
                </fieldset>
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "inline-flex", gap: 8 }}>
                  {!isNew && selected?.source === "builtin" && (
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={saving}
                      onClick={() => void handleResetBuiltin()}
                    >
                      <RotateCcw size={13} /> 重置为内置默认
                    </Button>
                  )}
                  {!isNew && selected && selected.source !== "builtin" && !isPluginReadonly && (
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={saving}
                      onClick={() => void handleDelete()}
                    >
                      <Trash2 size={13} /> 删除
                    </Button>
                  )}
                  {isPluginReadonly && (
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      如需移除此智能体，请前往「设置 → 插件」卸载所属资产插件
                    </span>
                  )}
                </div>
                {isPluginReadonly ? (
                  <Button variant="primary" size="sm" onClick={handleForkPluginAgent}>
                    <Copy size={14} /> 派生为自定义智能体
                  </Button>
                ) : (
                  <Button
                    variant="primary"
                    size="sm"
                    disabled={saving || !id.trim()}
                    onClick={() => void handleSave()}
                  >
                    <Save size={14} /> {saving ? "保存中..." : "保存角色"}
                  </Button>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>
    </div>
  );
}
