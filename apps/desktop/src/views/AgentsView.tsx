import { useEffect, useMemo, useState } from "react";
import {
  Bot,
  Copy,
  Lock,
  Plus,
  RotateCcw,
  Save,
  Search,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import { AssetPickerList, type AssetPickerItem } from "../components/config/AssetPickerList";
import { isReadonlyPluginAgent, splitNamespacedId } from "../components/studio/studioModel";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Select,
  SwitchRow,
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

type AgentTab = "prompt" | "capabilities" | "advanced";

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
  const [activeTab, setActiveTab] = useState<AgentTab>("prompt");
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
    setActiveTab("prompt");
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
  };

  const skillPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedSkills.map((sk) => ({
      id: sk.id,
      name: sk.name,
      meta: sk.id,
      badge:
        sk.id === "zf-core" || sk.id === "zf-orchestrator"
          ? "内核"
          : sk.plugin_id ?? undefined,
    }));
  }, [sharedSkills]);

  const mcpPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedMcps.map((m) => ({
      id: m.id,
      name: m.name,
      meta: m.id,
      locked: m.id === "zeroflow-core",
      badge: m.id === "zeroflow-core" ? "内核" : m.plugin_id ?? undefined,
    }));
  }, [sharedMcps]);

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
    if (sourceFilter === "custom" && (a.source === "builtin" || isReadonlyPluginAgent(a))) {
      return false;
    }
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      a.id.toLowerCase().includes(q) ||
      a.name.toLowerCase().includes(q) ||
      a.description.toLowerCase().includes(q) ||
      (a.plugin_id ?? "").toLowerCase().includes(q)
    );
  });

  const capabilitiesCount = skills.length + mcps.length;
  const advancedCount = customHooks.length + envPairs.length;

  const handleForkPluginAgent = () => {
    if (!selected) return;
    const { localId } = splitNamespacedId(selected.id);
    const baseSlug = (localId || selected.id).replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
    setIsNew(true);
    setActiveTab("prompt");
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
    setMcps(
      Array.from(new Set(["zeroflow-core", ...selected.mcps.filter((m) => !m.includes(":"))]))
    );
    setAuditEnabled(true);
    setCustomHooks(selected.hooks.filter((h) => h.kind === "command").map((h) => ({ ...h })));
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

  const sourceFilterOptions = (
    [
      { value: "all" as const, label: "全部", count: agents.length },
      {
        value: "plugin" as const,
        label: "插件",
        count: agents.filter((a) => isReadonlyPluginAgent(a)).length,
      },
      {
        value: "builtin" as const,
        label: "内置",
        count: agents.filter((a) => !isReadonlyPluginAgent(a) && a.source === "builtin").length,
      },
      {
        value: "custom" as const,
        label: "自定义",
        count: agents.filter((a) => !isReadonlyPluginAgent(a) && a.source !== "builtin").length,
      },
    ] as const
  ).filter((opt) => opt.value === "all" || opt.count > 0 || opt.value === sourceFilter);

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-config-split">
        {/* 左侧精简角色列表 */}
        <Panel>
          <PanelHeader
            title="角色列表"
            actions={
              <Button variant="primary" size="sm" onClick={handleStartCreate}>
                <Plus size={13} strokeWidth={1.5} /> 新建
              </Button>
            }
          />
          <PanelBody style={{ gap: 8 }}>
            <Input
              leftIcon={<Search size={14} strokeWidth={1.6} />}
              placeholder="搜索角色"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />

            {sourceFilterOptions.length > 2 && (
              <SegmentedControl<"all" | "plugin" | "builtin" | "custom">
                fullWidth
                value={sourceFilter}
                onChange={setSourceFilter}
                options={sourceFilterOptions.map(({ value, label }) => ({ value, label }))}
              />
            )}

            {filteredAgents.length === 0 ? (
              <EmptyState icon={<Bot size={16} strokeWidth={1.6} />} title="暂无匹配角色" />
            ) : (
              <div className="zf-agent-list">
                {filteredAgents.map((a) => {
                  const isSelected = !isNew && selected?.id === a.id;
                  const isPlugin = isReadonlyPluginAgent(a);
                  const modelBrief = a.model_id || a.runtime_id || "";
                  return (
                    <button
                      key={a.id}
                      type="button"
                      className={`zf-agent-list-row ${isSelected ? "is-selected" : ""}`.trim()}
                      onClick={() => {
                        setIsNew(false);
                        setSelectedId(a.id);
                      }}
                    >
                      <div className="zf-agent-list-row-top">
                        <span className="zf-agent-list-row-name">{a.name}</span>
                        {isPlugin ? (
                          <span className="zf-agent-list-row-tag">
                            <Lock size={12} strokeWidth={1.6} />
                            <span>{a.plugin_id ?? "插件"}</span>
                          </span>
                        ) : a.role_kind === "orchestrator" ? (
                          <span className="zf-agent-list-row-tag">编排</span>
                        ) : null}
                      </div>
                      <div className="zf-agent-list-row-bottom">
                        <span className="zf-agent-list-row-id zf-mono">{a.id}</span>
                        {modelBrief && (
                          <span className="zf-agent-list-row-model zf-mono">{modelBrief}</span>
                        )}
                      </div>
                    </button>
                  );
                })}
              </div>
            )}
          </PanelBody>
        </Panel>

        {/* 右侧三页签编辑区 */}
        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState icon={<Bot size={16} strokeWidth={1.6} />} title="选择或新建角色" />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={
                  isNew ? (
                    "新建 Agent"
                  ) : (
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                      <span>{selected?.name ?? id}</span>
                      <code className="zf-mono zf-studio-id-chip">{selected?.id ?? id}</code>
                    </span>
                  )
                }
                actions={
                  isPluginReadonly && selected ? (
                    <Badge variant="neutral">
                      <Lock size={12} strokeWidth={1.6} /> 只读 · {selected.plugin_id ?? "插件"}
                    </Badge>
                  ) : undefined
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {isPluginReadonly && selected && (
                  <div className="zf-readonly-strip" style={{ marginBottom: 0 }}>
                    <span className="zf-readonly-strip-text">
                      <Lock size={14} strokeWidth={1.5} />
                      <span>
                        来自插件 <code className="zf-mono">{selected.plugin_id ?? "plugin"}</code>（只读，点底部「派生副本」编辑）
                      </span>
                    </span>
                  </div>
                )}

                {/* 平铺下划线三页签（始终可自由切换） */}
                <div className="zf-subtabs" role="tablist" aria-label="Agent 配置分类">
                  <button
                    type="button"
                    role="tab"
                    aria-selected={activeTab === "prompt"}
                    className={`zf-subtab-btn ${activeTab === "prompt" ? "is-active" : ""}`.trim()}
                    onClick={() => setActiveTab("prompt")}
                  >
                    提示词与基础
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={activeTab === "capabilities"}
                    className={`zf-subtab-btn ${activeTab === "capabilities" ? "is-active" : ""}`.trim()}
                    onClick={() => setActiveTab("capabilities")}
                  >
                    <span>能力与工具</span>
                    <span className="zf-subtab-count">{capabilitiesCount}</span>
                  </button>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={activeTab === "advanced"}
                    className={`zf-subtab-btn ${activeTab === "advanced" ? "is-active" : ""}`.trim()}
                    onClick={() => setActiveTab("advanced")}
                  >
                    <span>高级</span>
                    {advancedCount > 0 && (
                      <span className="zf-subtab-count">{advancedCount}</span>
                    )}
                  </button>
                </div>

                {activeTab === "prompt" && (
                  <div className="zf-agent-tab-pane is-fill">
                    <div className="zf-agent-editor-meta">
                      <div
                        style={{
                          display: "grid",
                          gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1.45fr) 132px",
                          gap: 10,
                        }}
                      >
                        <Field label="ID">
                          <Input
                            className="zf-mono"
                            value={id}
                            disabled={!isNew || isPluginReadonly}
                            placeholder="rust-architect"
                            onChange={(e) => setId(e.target.value)}
                          />
                        </Field>
                        <Field label="名称">
                          <Input
                            value={name}
                            disabled={isPluginReadonly}
                            placeholder="Rust 架构师"
                            onChange={(e) => setName(e.target.value)}
                          />
                        </Field>
                        <Field label="职责">
                          <Select
                            value={roleKind}
                            disabled={isPluginReadonly}
                            onChange={(e) => setRoleKind(e.target.value)}
                          >
                            <option value="executor">执行者</option>
                            <option value="orchestrator">编排者</option>
                          </Select>
                        </Field>
                      </div>

                      <Field label="简介">
                        <Input
                          value={description}
                          disabled={isPluginReadonly}
                          placeholder="一句话描述专长"
                          onChange={(e) => setDescription(e.target.value)}
                        />
                      </Field>

                      <div className={supportedEfforts.length > 0 ? "zf-form-grid-3" : "zf-form-grid-2"}>
                        <Field label="运行时">
                          <Select
                            value={runtimeId}
                            disabled={isPluginReadonly}
                            onChange={(e) => {
                              setRuntimeId(e.target.value);
                              setModelId("");
                              setReasoningEffort("");
                            }}
                          >
                            <option value="">跟随默认</option>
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

                        <Field label="模型">
                          <Select
                            value={modelId}
                            disabled={isPluginReadonly || !runtimeId}
                            onChange={(e) => {
                              setModelId(e.target.value);
                              setReasoningEffort("");
                            }}
                          >
                            <option value="">
                              跟随默认{boundRt?.default_model ? ` · ${boundRt.default_model}` : ""}
                            </option>
                            {hasMissingModelFallback && <option value={modelId}>{modelId}</option>}
                            {scannedModels.map((m) => (
                              <option key={m.id} value={m.id}>
                                {m.display_name}
                              </option>
                            ))}
                          </Select>
                        </Field>

                        {supportedEfforts.length > 0 && (
                          <Field label="思考等级">
                            <Select
                              value={reasoningEffort}
                              disabled={isPluginReadonly}
                              onChange={(e) => setReasoningEffort(e.target.value)}
                            >
                              <option value="">跟随默认</option>
                              {supportedEfforts.map((eff) => (
                                <option key={eff} value={eff}>
                                  {eff}
                                </option>
                              ))}
                            </Select>
                          </Field>
                        )}
                      </div>
                    </div>

                    <div className="zf-agent-prompt-section">
                      <div className="zf-agent-prompt-head">
                        <span className="zf-agent-prompt-label">系统提示词</span>
                        <span className="zf-agent-prompt-count zf-mono zf-tabular">
                          {systemPrompt.length} 字
                        </span>
                      </div>
                      <Textarea
                        className="zf-mono zf-agent-prompt-textarea"
                        readOnly={isPluginReadonly}
                        value={systemPrompt}
                        placeholder="定义角色的工程方法论、交付标准与边界"
                        onChange={(e) => setSystemPrompt(e.target.value)}
                      />
                    </div>
                  </div>
                )}

                {activeTab === "capabilities" && (
                  <div className="zf-agent-tab-pane">
                    <div className="zf-agent-flat-section">
                      <AssetPickerList
                        label="Skills"
                        items={skillPickerItems}
                        selectedIds={skills}
                        disabled={isPluginReadonly}
                        searchPlaceholder="搜索 Skill"
                        emptyText="暂未添加 Skill"
                        onChange={setSkills}
                      />
                    </div>

                    <div className="zf-agent-flat-section">
                      <AssetPickerList
                        label="MCP 服务"
                        items={mcpPickerItems}
                        selectedIds={mcps}
                        disabled={isPluginReadonly}
                        searchPlaceholder="搜索 MCP 服务"
                        emptyText="仅挂载内核 MCP"
                        onChange={(next) =>
                          setMcps(Array.from(new Set(["zeroflow-core", ...next])))
                        }
                      />
                    </div>

                    <div className="zf-agent-flat-section">
                      <div className="zf-agent-flat-section-head">
                        <span className="zf-agent-flat-section-title">工具权限</span>
                      </div>
                      <SwitchRow
                        label="允许执行 Shell"
                        checked={allowShell}
                        disabled={isPluginReadonly}
                        onChange={setAllowShell}
                      />
                      <SwitchRow
                        label="允许写入文件"
                        checked={allowFileWrite}
                        disabled={isPluginReadonly}
                        onChange={setAllowFileWrite}
                      />
                      <SwitchRow
                        label="工具审计遥测"
                        checked={auditEnabled}
                        disabled={isPluginReadonly}
                        onChange={setAuditEnabled}
                      />

                      <div className="zf-form-grid-2" style={{ marginTop: 4 }}>
                        <Field label="Worktree 策略">
                          <Select
                            value={worktreeIsolation}
                            disabled={isPluginReadonly}
                            onChange={(e) => setWorktreeIsolation(e.target.value)}
                          >
                            <option value="">跟随节点与项目设置</option>
                            <option value="isolated">强制独立隔离</option>
                            <option value="shared">共享工作区</option>
                          </Select>
                        </Field>
                        <Field label="禁用工具" hint="逗号分隔">
                          <Input
                            className="zf-mono"
                            value={disallowedText}
                            disabled={isPluginReadonly}
                            placeholder="AskUserQuestion"
                            onChange={(e) => setDisallowedText(e.target.value)}
                          />
                        </Field>
                      </div>
                    </div>
                  </div>
                )}

                {activeTab === "advanced" && (
                  <div className="zf-agent-tab-pane">
                    <div className="zf-agent-flat-section">
                      <div className="zf-agent-flat-section-head">
                        <span className="zf-agent-flat-section-title">
                          自定义 Hooks
                        </span>
                        {!isPluginReadonly && (
                          <Button
                            variant="ghost"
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
                            <Plus size={14} strokeWidth={1.6} /> 添加
                          </Button>
                        )}
                      </div>

                      {customHooks.length === 0 ? (
                        <div className="zf-studio-empty-hint">暂无自定义 Hook</div>
                      ) : (
                        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                          {customHooks.map((h, idx) => (
                            <div
                              key={idx}
                              className="zf-kv-row"
                              style={{ gridTemplateColumns: "120px 1fr 1.4fr auto" }}
                            >
                              <Select
                                value={h.event}
                                disabled={isPluginReadonly}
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
                                disabled={isPluginReadonly}
                                placeholder="匹配器 (*)"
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
                                disabled={isPluginReadonly}
                                placeholder="命令"
                                value={h.command}
                                onChange={(e) =>
                                  setCustomHooks((prev) =>
                                    prev.map((item, i) =>
                                      i === idx ? { ...item, command: e.target.value } : item
                                    )
                                  )
                                }
                              />
                              {!isPluginReadonly ? (
                                <Button
                                  variant="ghost"
                                  size="icon"
                                  aria-label="删除 Hook"
                                  onClick={() =>
                                    setCustomHooks((prev) => prev.filter((_, i) => i !== idx))
                                  }
                                >
                                  <Trash2 size={14} strokeWidth={1.6} />
                                </Button>
                              ) : (
                                <span />
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>

                    <div className="zf-agent-flat-section">
                      <div className="zf-agent-flat-section-head">
                        <span className="zf-agent-flat-section-title">环境变量</span>
                        {!isPluginReadonly && (
                          <Button
                            variant="ghost"
                            size="xs"
                            onClick={() =>
                              setEnvPairs((prev) => [...prev, { key: "", value: "" }])
                            }
                          >
                            <Plus size={14} strokeWidth={1.6} /> 添加
                          </Button>
                        )}
                      </div>

                      {envPairs.length === 0 ? (
                        <div className="zf-studio-empty-hint">暂无环境变量</div>
                      ) : (
                        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                          {envPairs.map((row, idx) => (
                            <div key={idx} className="zf-kv-row">
                              <Input
                                className="zf-mono"
                                disabled={isPluginReadonly}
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
                                disabled={isPluginReadonly}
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
                              {!isPluginReadonly ? (
                                <Button
                                  variant="ghost"
                                  size="icon"
                                  aria-label="删除变量"
                                  onClick={() =>
                                    setEnvPairs((prev) => prev.filter((_, i) => i !== idx))
                                  }
                                >
                                  <Trash2 size={14} strokeWidth={1.6} />
                                </Button>
                              ) : (
                                <span />
                              )}
                            </div>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                )}
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  {!isNew && selected?.source === "builtin" && (
                    <Button
                      variant="secondary"
                      size="md"
                      disabled={saving}
                      onClick={() => void handleResetBuiltin()}
                    >
                      <RotateCcw size={14} strokeWidth={1.5} /> 重置默认
                    </Button>
                  )}
                  {!isNew && selected && selected.source !== "builtin" && !isPluginReadonly && (
                    <Button
                      variant="danger"
                      size="md"
                      disabled={saving}
                      onClick={() => void handleDelete()}
                    >
                      <Trash2 size={14} strokeWidth={1.5} /> 删除
                    </Button>
                  )}
                  {isPluginReadonly && (
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      可在「插件」中卸载所属插件
                    </span>
                  )}
                </div>
                {isPluginReadonly ? (
                  <Button variant="primary" size="md" onClick={handleForkPluginAgent}>
                    <Copy size={14} strokeWidth={1.5} /> 派生副本
                  </Button>
                ) : (
                  <Button
                    variant="primary"
                    size="md"
                    disabled={saving || !id.trim()}
                    onClick={() => void handleSave()}
                  >
                    <Save size={14} strokeWidth={1.5} /> {saving ? "保存中…" : "保存"}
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
