import { useEffect, useMemo, useState } from "react";
import { Bot, Copy, Lock, Save, X } from "lucide-react";
import { api } from "../../api";
import { AssetPickerList, type AssetPickerItem } from "./AssetPickerList";
import { isReadonlyPluginAgent, splitNamespacedId } from "../studio/studioModel";
import {
  LOCAL_HOST_ID,
  type AgentHookConfig,
  type AgentProfile,
  type AgentProfileInput,
  type HostId,
  type RuntimeView,
  type SharedMcpServer,
  type SharedSkill,
} from "../../types";
import {
  Badge,
  Button,
  Field,
  FollowRuntimeLabel,
  Input,
  ModelBrandLabel,
  NoticeBanner,
  RuntimeBrandLabel,
  Select,
  SwitchRow,
  Tabs,
  Textarea,
  toast,
} from "../ui";
import { formatReasoningEffortLabel } from "../../utils/runtimeDisplay";

interface Props {
  open: boolean;
  /** 目标主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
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
  { id: "zf-hook-post-tool", event: "PostToolUse", matcher: "*", command: "zf hook post-tool" },
];

type DrawerTab = "prompt" | "capabilities";

export function InlineAgentDrawer({
  open,
  hostId = LOCAL_HOST_ID,
  mode,
  sourceAgent,
  defaultRoleKind = "executor",
  runtimeConfigs,
  sharedSkills,
  sharedMcps,
  onClose,
  onSaved,
}: Props) {
  const [activeTab, setActiveTab] = useState<DrawerTab>("prompt");
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [roleKind, setRoleKind] = useState<"executor" | "orchestrator">(defaultRoleKind);
  const [runtimeId, setRuntimeId] = useState("");
  const [modelId, setModelId] = useState("");
  const [effort, setEffort] = useState("");
  const [skills, setSkills] = useState<string[]>(["zf-core"]);
  const [mcps, setMcps] = useState<string[]>(["zeroflow-ui"]);
  const [allowShell, setAllowShell] = useState(true);
  const [allowFileWrite, setAllowFileWrite] = useState(true);
  const [systemPrompt, setSystemPrompt] = useState("");
  const [saving, setSaving] = useState(false);

  const [activeMode, setActiveMode] = useState<"edit" | "create" | "clone">(mode);

  useEffect(() => {
    setActiveMode(mode);
    setActiveTab("prompt");
  }, [mode, open, sourceAgent?.id]);

  const isReadonlyView = activeMode === "edit" && isReadonlyPluginAgent(sourceAgent);
  const isCreating = activeMode === "create" || activeMode === "clone" || !sourceAgent;

  useEffect(() => {
    if (!open) return;
    if (activeMode === "edit" && sourceAgent) {
      setId(sourceAgent.id);
      setName(sourceAgent.name);
      setDescription(sourceAgent.description);
      setRoleKind(sourceAgent.role_kind === "orchestrator" ? "orchestrator" : "executor");
      setRuntimeId(sourceAgent.runtime_id ?? "");
      setModelId(sourceAgent.model_id ?? "");
      setEffort(sourceAgent.reasoning_effort ?? "");
      setSkills([...sourceAgent.skills]);
      setMcps(Array.from(new Set(["zeroflow-ui", ...sourceAgent.mcps.filter((m) => m !== "zeroflow-core")])));
      setAllowShell(sourceAgent.tools_policy.allow_shell);
      setAllowFileWrite(sourceAgent.tools_policy.allow_file_write);
      setSystemPrompt(sourceAgent.system_prompt);
    } else if (activeMode === "clone" && sourceAgent) {
      const { localId } = splitNamespacedId(sourceAgent.id);
      const baseSlug = (localId || sourceAgent.id).replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
      setId(`${baseSlug}-custom`);
      setName(`${sourceAgent.name} (自定义)`);
      setDescription(sourceAgent.description);
      setRoleKind(sourceAgent.role_kind === "orchestrator" ? "orchestrator" : "executor");
      setRuntimeId(sourceAgent.runtime_id ?? "");
      setModelId(sourceAgent.model_id ?? "");
      setEffort(sourceAgent.reasoning_effort ?? "");
      setSkills(sourceAgent.skills.filter((s) => !s.includes(":")));
      setMcps(
        Array.from(new Set(["zeroflow-ui", ...sourceAgent.mcps.filter((m) => m !== "zeroflow-core" && !m.includes(":"))]))
      );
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
      setMcps(["zeroflow-ui"]);
      setAllowShell(true);
      setAllowFileWrite(true);
      setSystemPrompt("");
    }
  }, [open, activeMode, sourceAgent, defaultRoleKind]);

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
      locked: m.id === "zeroflow-ui" || m.id === "zeroflow-core",
      badge: m.id === "zeroflow-ui" || m.id === "zeroflow-core" ? "UI 必启" : m.plugin_id ?? undefined,
    }));
  }, [sharedMcps]);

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
    if (isReadonlyView) {
      toast.err("核心内置或插件提供的智能体为只读，请先派生副本为自定义智能体");
      return;
    }
    const cleanId = id.trim();
    if (!cleanId) {
      toast.err("请填写 Agent ID");
      return;
    }
    if (isCreating && cleanId.includes(":")) {
      toast.err("自定义智能体 ID 不能包含 `:`（保留给资产插件命名空间）");
      return;
    }
    setSaving(true);
    try {
      // 写入内置功能 Hook，并保留来源 Agent 其余有效的 Hook（审计遥测与自定义命令 Hook）；空 Hook 不写入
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
        ...(sourceAgent?.hooks ?? [])
          .filter(
            (h) =>
              h.id.trim() &&
              h.command.trim() &&
              !MANDATORY_HOOK_DEFS.some((d) => d.id === h.id)
          )
          .map((h) => ({ ...h })),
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
        mcps: Array.from(new Set(["zeroflow-ui", ...mcps.filter((m) => m !== "zeroflow-core")])),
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
      const hostApi = api.forHost(hostId);
      const saved = await hostApi.saveAgent(input);
      const nextAgents = await hostApi.listAgents();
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
        className="zf-drawer-panel zf-inspector"
        role="dialog"
        aria-modal="true"
        aria-label="编辑 Agent 预设"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="zf-drawer-header">
          <div className="zf-drawer-title-group">
            <Bot size={16} strokeWidth={1.5} />
            <strong>
              {isReadonlyView
                ? sourceAgent?.name ?? "查看 Agent"
                : activeMode === "edit"
                ? sourceAgent?.name ?? "编辑 Agent"
                : activeMode === "clone"
                ? `派生 · ${sourceAgent?.name ?? ""}`
                : "新建 Agent"}
            </strong>
            {isReadonlyView && (
              <Badge variant="neutral">
                <Lock size={12} strokeWidth={1.5} />{" "}
                {sourceAgent?.plugin_id ?? (sourceAgent?.source === "builtin" ? "核心内置" : "只读")}
              </Badge>
            )}
          </div>
          <Button variant="ghost" size="icon" aria-label="关闭抽屉" onClick={onClose}>
            <X size={16} strokeWidth={1.5} />
          </Button>
        </div>

        <div className="zf-drawer-body" style={{ gap: 12 }}>
          {isReadonlyView && sourceAgent && (
            <NoticeBanner
              tone="neutral"
              icon={<Lock size={14} strokeWidth={1.5} />}
              action={
                <Button variant="secondary" size="xs" onClick={() => setActiveMode("clone")}>
                  <Copy size={14} strokeWidth={1.5} /> 派生副本
                </Button>
              }
            >
              {sourceAgent.source === "builtin" ? (
                <>核心内置角色为只读，不可直接编辑</>
              ) : (
                <>
                  来自资产包 <code className="zf-mono">{sourceAgent.plugin_id ?? "plugin"}</code>，不可直接编辑
                </>
              )}
            </NoticeBanner>
          )}

          <Tabs<"prompt" | "capabilities">
            value={activeTab}
            onChange={setActiveTab}
            ariaLabel="Agent 抽屉分类"
            items={[
              { value: "prompt", label: "提示词与基础" },
              {
                value: "capabilities",
                label: "能力与工具",
                count: skills.length + mcps.length,
              },
            ]}
          />

          {activeTab === "prompt" ? (
            <div className="zf-agent-tab-pane is-fill">
              <div className="zf-agent-editor-meta">
                <div className="zf-form-grid-2">
                  <Field label="ID">
                    <Input
                      className="zf-mono"
                      value={id}
                      disabled={!isCreating || isReadonlyView}
                      placeholder="rust-architect"
                      onChange={(e) => setId(e.target.value)}
                    />
                  </Field>
                  <Field label="名称">
                    <Input
                      value={name}
                      disabled={isReadonlyView}
                      placeholder="Rust 架构师"
                      onChange={(e) => setName(e.target.value)}
                    />
                  </Field>
                </div>

                <div className="zf-form-grid-2">
                  <Field label="职责">
                    <Select
                      value={roleKind}
                      disabled={isReadonlyView}
                      onChange={(e) =>
                        setRoleKind(
                          e.target.value === "orchestrator" ? "orchestrator" : "executor"
                        )
                      }
                    >
                      <option value="executor">执行者</option>
                      <option value="orchestrator">编排者</option>
                    </Select>
                  </Field>
                  <Field label="简介">
                    <Input
                      value={description}
                      disabled={isReadonlyView}
                      placeholder="一句话描述职责"
                      onChange={(e) => setDescription(e.target.value)}
                    />
                  </Field>
                </div>

                <div className="zf-form-grid-2">
                  <Field label="运行时">
                    <Select
                      value={runtimeId}
                      disabled={isReadonlyView}
                      onValueChange={(nextRt) => {
                        setRuntimeId(nextRt);
                        setModelId("");
                        setEffort("");
                      }}
                      options={[
                        {
                          value: "",
                          label: <FollowRuntimeLabel label="跟随会话" size={13} />,
                          textLabel: "跟随会话",
                        },
                        ...runtimeConfigs
                          .filter((r) => r.enabled || r.runtime_id === runtimeId)
                          .map((r) => ({
                            value: r.runtime_id,
                            label: (
                              <RuntimeBrandLabel
                                runtimeId={r.runtime_id}
                                label={r.display_name}
                                size={14}
                              />
                            ),
                            textLabel: r.display_name,
                          })),
                      ]}
                    />
                  </Field>
                  <Field label="模型">
                    <Select
                      value={modelId}
                      disabled={isReadonlyView || !runtimeId}
                      onValueChange={(nextModel) => {
                        setModelId(nextModel);
                        setEffort("");
                      }}
                      options={[
                        (() => {
                          const followText = `跟随会话${
                            boundRt?.default_model
                              ? ` · ${
                                  scannedModels.find((m) => m.id === boundRt.default_model)
                                    ?.display_name || boundRt.default_model
                                }`
                              : ""
                          }`;
                          return {
                            value: "",
                            label: <FollowRuntimeLabel label={followText} size={13} />,
                            textLabel: followText,
                          };
                        })(),
                        ...(modelId && !scannedModels.some((m) => m.id === modelId)
                          ? [
                              {
                                value: modelId,
                                label: (
                                  <ModelBrandLabel
                                    modelId={modelId}
                                    label={modelId}
                                    size={14}
                                    mono
                                  />
                                ),
                                textLabel: modelId,
                              },
                            ]
                          : []),
                        ...scannedModels.map((m) => ({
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
                  </Field>
                </div>

                {supportedEfforts.length > 0 && (
                  <Field label="思考等级">
                    <Select
                      value={effort}
                      disabled={isReadonlyView}
                      onChange={(e) => setEffort(e.target.value)}
                    >
                      <option value="">跟随会话</option>
                      {supportedEfforts.map((lv) => (
                        <option key={lv} value={lv}>
                          {formatReasoningEffortLabel(lv)}
                        </option>
                      ))}
                    </Select>
                  </Field>
                )}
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
                  readOnly={isReadonlyView}
                  value={systemPrompt}
                  placeholder="定义角色的工程方法论、交付标准与边界"
                  onChange={(e) => setSystemPrompt(e.target.value)}
                />
              </div>
            </div>
          ) : (
            <div className="zf-agent-tab-pane">
              <div className="zf-agent-flat-section">
                <AssetPickerList
                  label="Skills"
                  items={skillPickerItems}
                  selectedIds={skills}
                  disabled={isReadonlyView}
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
                  disabled={isReadonlyView}
                  searchPlaceholder="搜索 MCP 服务"
                  emptyText="仅挂载内核 MCP"
                  onChange={(next) =>
                    setMcps(Array.from(new Set(["zeroflow-ui", ...next.filter((m) => m !== "zeroflow-core")])))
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
                  disabled={isReadonlyView}
                  onChange={setAllowShell}
                />
                <SwitchRow
                  label="允许写入文件"
                  checked={allowFileWrite}
                  disabled={isReadonlyView}
                  onChange={setAllowFileWrite}
                />
              </div>
            </div>
          )}
        </div>

        <div className="zf-drawer-footer">
          <Button variant="ghost" size="sm" onClick={onClose}>
            {isReadonlyView ? "关闭" : "取消"}
          </Button>
          {isReadonlyView ? (
            <Button variant="primary" size="sm" onClick={() => setActiveMode("clone")}>
              <Copy size={14} strokeWidth={1.5} /> 派生副本
            </Button>
          ) : (
            <Button
              variant="primary"
              size="sm"
              disabled={saving || !id.trim()}
              onClick={() => void handleSave()}
            >
              {activeMode === "clone" ? (
                <Copy size={14} strokeWidth={1.5} />
              ) : (
                <Save size={14} strokeWidth={1.5} />
              )}
              {saving ? "保存中…" : activeMode === "clone" ? "保存并绑定" : "保存"}
            </Button>
          )}
        </div>
      </aside>
    </div>
  );
}
