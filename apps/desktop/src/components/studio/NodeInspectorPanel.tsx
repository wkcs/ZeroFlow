import { useEffect, useMemo, useState } from "react";
import {
  Braces,
  ChevronDown,
  ChevronRight,
  Copy,
  Maximize2,
  MoreHorizontal,
  Pencil,
  Plus,
  RefreshCw,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { LOCAL_HOST_ID, type AgentProfile, type IndexedUiSlot, type OutputKind, type RuntimeView, type SharedSkill } from "../../types";
import { AssetPickerList, type AssetPickerItem } from "../config/AssetPickerList";
import { EffectiveConfigWaterfall } from "../config/EffectiveConfigWaterfall";
import { PluginSlotHost } from "../plugins";
import {
  Badge,
  Button,
  Checkbox,
  DropdownMenu,
  Field,
  Input,
  SegmentedControl,
  Select,
  Switch,
  SwitchRow,
  Tabs,
  Textarea,
} from "../ui";
import {
  createDefaultSubWorkflow,
  DEFAULT_ORCHESTRATOR_AGENT,
  DEFAULT_WORKER_AGENT,
  defaultOutputsForKind,
  deriveIncomingDependencies,
  inferNodeKind,
  isReadonlyPluginAgent,
  isValidSafeRelPath,
  isValidSlug,
  resolveAgentProfile,
  type ArtifactRefOption,
  type ArtifactType,
  type IsolationMode,
  type JoinPolicy,
  type NodeGate,
  type OrchestrationMode,
  type ShellMode,
  type StudioConsumeSpec,
  type StudioEdgeData,
  type StudioNodeData,
  type StudioVerifierSpec,
  type WorktreeMode,
  type WriteScope,
} from "./studioModel";
import { StudioSection } from "./StudioSection";

interface Props {
  node: StudioNodeData;
  scopeNodes: StudioNodeData[];
  scopeEdges: StudioEdgeData[];
  allArtifactRefs: ArtifactRefOption[];
  workflowInputKeys?: string[];
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedSkills?: SharedSkill[];
  activeWorkspaceId?: string | null;
  pluginInspectorSlots?: IndexedUiSlot[];
  readOnly?: boolean;
  onMutateNode: (
    fn: (node: StudioNodeData, edges: StudioEdgeData[]) => StudioEdgeData[] | void
  ) => void;
  onRenameNode: (oldId: string, newId: string) => void;
  onDeleteNode: (nodeId: string) => void;
  onEnterSubworkflow: (nodeId: string) => void;
  onEditAgent?: (agent: AgentProfile | null, mode: "edit" | "create" | "clone") => void;
}

const DYNAMIC_TEMPLATE_VARS = [
  { token: "{{task.id}}", label: "子任务 ID" },
  { token: "{{task.title}}", label: "子任务标题" },
  { token: "{{task.inputs.scope}}", label: "作用域" },
  { token: "{{task.inputs.acceptance}}", label: "验收标准" },
];

type NodeTab = "basic" | "policy" | "plugin";

export function NodeInspectorPanel({
  node,
  scopeNodes,
  scopeEdges,
  allArtifactRefs,
  workflowInputKeys = [],
  agents,
  runtimeConfigs,
  sharedSkills = [],
  activeWorkspaceId = null,
  pluginInspectorSlots = [],
  readOnly = false,
  onMutateNode,
  onRenameNode,
  onDeleteNode,
  onEnterSubworkflow,
  onEditAgent,
}: Props) {
  const kind = inferNodeKind(node);
  const isControl = kind === "start" || kind === "end";
  const isWorkflow = kind === "workflow";

  const [activeTab, setActiveTab] = useState<NodeTab>("basic");
  const [idDraftState, setIdDraftState] = useState({ forId: node.id, value: node.id });
  const [customReviewArt, setCustomReviewArt] = useState("");
  const [showOverridePanel, setShowOverridePanel] = useState(false);
  const [expandedArtIdx, setExpandedArtIdx] = useState<number | null>(null);
  const [inspectorSlotRefreshTokens, setInspectorSlotRefreshTokens] = useState<
    Record<string, number>
  >({});
  const effectiveReviewGate = node.review_gate ?? node.human_review;
  const reviewChecklistJoined = (effectiveReviewGate?.checklist ?? []).join("\n");
  const [checklistDraft, setChecklistDraft] = useState(reviewChecklistJoined);

  useEffect(() => {
    setChecklistDraft(reviewChecklistJoined);
  }, [node.id, reviewChecklistJoined]);

  useEffect(() => {
    setIdDraftState({ forId: node.id, value: node.id });
    setCustomReviewArt("");
    setExpandedArtIdx(null);
    setActiveTab("basic");
    setShowOverridePanel(
      Boolean(
        node.runtime ||
          node.model ||
          node.reasoning_effort ||
          (node.skills && node.skills.length > 0)
      )
    );
  }, [node.id]);

  // 当已选中的插件扩展插槽全部卸载归零时，自动切回基础页签（严格位于 if (isControl) 提前返回之前）
  useEffect(() => {
    if (activeTab === "plugin" && pluginInspectorSlots.length === 0) {
      setActiveTab("basic");
    }
  }, [activeTab, pluginInspectorSlots.length]);

  const skillPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedSkills
      .filter((sk) => sk.id !== "zf-core" && sk.id !== "zf-orchestrator")
      .map((sk) => ({
        id: sk.id,
        name: sk.name,
        meta: sk.id,
        badge: sk.plugin_id ?? undefined,
      }));
  }, [sharedSkills]);

  const agentPickerItems = useMemo<AssetPickerItem[]>(() => {
    return agents.map((ag) => ({
      id: ag.id,
      name: ag.name,
      meta: ag.id,
      badge: ag.plugin_id ?? (ag.role_kind === "orchestrator" ? "编排" : undefined),
    }));
  }, [agents]);

  const idDraft = idDraftState.forId === node.id ? idDraftState.value : node.id;
  const trimmedId = idDraft.trim();
  const idChanged = idDraftState.forId === node.id && trimmedId !== node.id;
  const idDuplicate =
    idChanged && scopeNodes.some((n) => n.id === trimmedId && n.id !== node.id);
  const idValid = isValidSlug(trimmedId) && !idDuplicate;

  const commitNodeId = () => {
    if (readOnly || idDraftState.forId !== node.id || !idChanged) return;
    if (idValid) {
      onRenameNode(node.id, trimmedId);
    } else {
      setIdDraftState({ forId: node.id, value: node.id });
    }
  };

  if (isControl) {
    const startPorts =
      node.outputs && node.outputs.length > 0
        ? node.outputs
        : defaultOutputsForKind("start");
    const primaryPort = startPorts[0];

    return (
      <div className="zf-studio-inspector-stack zf-inspector">
        <div className="zf-studio-inspector-head">
          <div className="zf-studio-inspector-head-left">
            <Badge variant={kind === "start" ? "info" : "ok"}>
              {kind === "start" ? "开始" : "结束"}
            </Badge>
            <code className="zf-mono zf-studio-id-chip">{node.id}</code>
          </div>
          <span className="zf-studio-head-sub">
            {kind === "start" ? "流程入口" : "流程出口"}
          </span>
        </div>

        <StudioSection title="基本信息" collapsible={false}>
          <Field label="名称">
            <Input
              value={node.name}
              disabled={readOnly}
              onChange={(e) => {
                const val = e.target.value;
                onMutateNode((t) => {
                  t.name = val;
                });
              }}
            />
          </Field>
          {kind === "start" && primaryPort && (
            <Field label="入口标签">
              <Input
                value={primaryPort.label}
                disabled={readOnly}
                placeholder="开始"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    const list =
                      t.outputs && t.outputs.length > 0
                        ? [...t.outputs]
                        : defaultOutputsForKind("start");
                    list[0] = { ...list[0], id: "next", kind: "next", label: val };
                    t.outputs = list;
                  });
                }}
              />
            </Field>
          )}
          <div className="zf-studio-empty-hint">
            {kind === "start"
              ? "由引擎自动调度，不可删除"
              : "由总编排角色负责收口，不可删除"}
          </div>
        </StudioSection>
      </div>
    );
  }

  const rawBoundAgent = isWorkflow
    ? node.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
    : node.agent ?? "";
  const resolvedAgent = resolveAgentProfile(agents, rawBoundAgent);
  const selectAgentValue = agents.some((a) => a.id === rawBoundAgent)
    ? rawBoundAgent
    : resolvedAgent && !rawBoundAgent.startsWith("agents/")
    ? resolvedAgent.id
    : rawBoundAgent;

  const sortedAgents = [...agents].sort((a, b) => {
    const preferRole = isWorkflow ? "orchestrator" : "executor";
    const pa = a.role_kind === preferRole ? 0 : 1;
    const pb = b.role_kind === preferRole ? 0 : 1;
    if (pa !== pb) return pa - pb;
    return a.id.localeCompare(b.id);
  });

  const outputs =
    node.outputs && node.outputs.length > 0 ? node.outputs : defaultOutputsForKind(kind);
  const artifacts = node.artifacts ?? [];
  const incomingDeps = deriveIncomingDependencies(scopeNodes, scopeEdges, node.id);
  const siblingWorkNodes = scopeNodes.filter((n) => {
    const k = inferNodeKind(n);
    return n.id !== node.id && k !== "start" && k !== "end";
  });

  const planSourceVal = node.plan_source ?? "";
  const planSourceInvalid =
    Boolean(planSourceVal.trim()) &&
    (!planSourceVal.includes(".") ||
      planSourceVal.split(".").length !== 2 ||
      planSourceVal.split(".").some((s) => !s.trim()));

  const upstreamArtifactRefs = allArtifactRefs.filter((r) => r.nodeId !== node.id);

  const reviewGateEnabled = Boolean(effectiveReviewGate);
  const reviewArtifacts = effectiveReviewGate?.artifacts ?? [];
  const onFailureEnabled = Boolean(node.on_failure);
  const allowedAgents = node.constraints?.allowed_agents ?? [];

  const nodeOverrideRuntime = node.runtime ?? "";
  const nodeOverrideModel = node.model ?? "";
  const nodeOverrideEffort = node.reasoning_effort ?? "";
  const nodeSkills = node.skills ?? [];
  const hasNodeOverrides = Boolean(
    nodeOverrideRuntime || nodeOverrideModel || nodeOverrideEffort || nodeSkills.length > 0
  );

  const effectiveRuntimeId =
    nodeOverrideRuntime ||
    resolvedAgent?.runtime_id ||
    runtimeConfigs.find((r) => r.enabled)?.runtime_id ||
    "";
  const effectiveRtObj =
    runtimeConfigs.find((r) => r.runtime_id === effectiveRuntimeId) ?? null;
  const scannedModels = effectiveRtObj?.scan?.models ?? [];
  const selectedModelObj =
    scannedModels.find(
      (m) =>
        m.id === (nodeOverrideModel || resolvedAgent?.model_id || effectiveRtObj?.default_model)
    ) ?? null;
  const supportedEfforts = selectedModelObj?.supported_reasoning_efforts ?? [];

  const strategyCount =
    (node.dynamic ? 1 : 0) +
    (node.when?.trim() ? 1 : 0) +
    (node.worktree && node.worktree !== "inherit" ? 1 : 0) +
    (node.join_policy && node.join_policy !== "all_success" ? 1 : 0) +
    (onFailureEnabled ? 1 : 0) +
    (outputs.length > 1 ? 1 : 0) +
    (node.gate === "orchestrator" ? 1 : 0) +
    (node.capabilities ? 1 : 0) +
    (node.consumes?.length ? 1 : 0) +
    (node.verify?.length ? 1 : 0);

  const toggleReviewArtifact = (name: string) => {
    if (readOnly) return;
    const clean = name.trim();
    if (!clean) return;
    onMutateNode((t) => {
      const base = t.review_gate ?? t.human_review ?? { artifacts: [], required: true };
      const current = { ...base, artifacts: [...(base.artifacts ?? [])] };
      const list = current.artifacts ?? [];
      const next = list.includes(clean) ? list.filter((x) => x !== clean) : [...list, clean];
      t.review_gate = { ...current, artifacts: next };
      delete t.human_review;
    });
  };

  const insertBriefToken = (token: string) => {
    if (readOnly) return;
    onMutateNode((t) => {
      const prev = t.prompt_brief ?? "";
      t.prompt_brief = prev ? `${prev}${prev.endsWith(" ") ? "" : " "}${token}` : token;
    });
  };

  const resetAllOverrides = () => {
    if (readOnly) return;
    onMutateNode((t) => {
      delete t.runtime;
      delete t.model;
      delete t.reasoning_effort;
      delete t.skills;
    });
  };

  const handleAddArtifact = () => {
    if (readOnly) return;
    const nextIdx = artifacts.length;
    onMutateNode((t) => {
      const list = [...(t.artifacts ?? [])];
      const idx = list.length + 1;
      list.push({
        name: `artifact-${idx}`,
        type: "markdown",
        path: `outputs/artifact-${idx}.md`,
        required: true,
      });
      t.artifacts = list;
    });
    setExpandedArtIdx(nextIdx);
  };

  const failureStrategyValue =
    node.on_failure?.strategy === "targeted_subtasks" ||
    node.on_failure?.strategy === "full_retry"
      ? node.on_failure.strategy
      : "default";

  return (
    <div className="zf-studio-inspector-stack zf-inspector">
      {/* 精简身份头 */}
      <div className="zf-studio-inspector-head">
        <div className="zf-studio-inspector-head-left">
          <Badge variant={isWorkflow ? "info" : "neutral"}>
            {isWorkflow ? "子工作流" : "任务"}
          </Badge>
          {node.dynamic && <Badge variant="dynamic">裂化</Badge>}
          <code className="zf-mono zf-studio-id-chip" title={node.id}>
            {node.id}
          </code>
        </div>
        <div className="zf-studio-inspector-head-right">
          {isWorkflow && (
            <Button variant="ghost" size="xs" onClick={() => onEnterSubworkflow(node.id)}>
              <Maximize2 size={14} strokeWidth={1.6} /> 进入子流
            </Button>
          )}
          {!readOnly && (
            <DropdownMenu
              align="end"
              ariaLabel="节点操作菜单"
              minWidth={140}
              trigger={({ ref, toggle, ariaProps }) => (
                <Button
                  ref={ref}
                  variant="ghost"
                  size="icon"
                  aria-label="更多操作"
                  onClick={toggle}
                  {...ariaProps}
                >
                  <MoreHorizontal size={14} strokeWidth={1.6} />
                </Button>
              )}
              items={[
                {
                  id: "delete",
                  label: "删除节点",
                  icon: <Trash2 size={14} strokeWidth={1.6} />,
                  danger: true,
                  onSelect: () => onDeleteNode(node.id),
                },
              ]}
            />
          )}
        </div>
      </div>

      {/* 子页签：基础 | 策略 | 扩展（按需展示，始终可切换，不受只读态锁死） */}
      <Tabs<NodeTab>
        value={activeTab}
        onChange={setActiveTab}
        ariaLabel="节点属性分类"
        items={[
          { value: "basic", label: "基础" },
          {
            value: "policy",
            label: "策略",
            count: strategyCount > 0 ? strategyCount : undefined,
          },
          ...(pluginInspectorSlots.length > 0
            ? [
                {
                  value: "plugin" as const,
                  label: "扩展",
                  count: pluginInspectorSlots.length,
                },
              ]
            : []),
        ]}
      />

      {activeTab === "basic" ? (
        <>
          {/* 名称与指令 */}
          <StudioSection title="名称与指令" collapsible={false}>
            <Field label="名称">
              <Input
                value={node.name}
                disabled={readOnly}
                placeholder="例如：需求澄清"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.name = val;
                  });
                }}
              />
            </Field>

            <Field
              label="任务指令"
              hint={
                !readOnly ? (
                  <DropdownMenu
                    align="end"
                    ariaLabel="插入模板变量"
                    minWidth={240}
                    trigger={({ ref, toggle, ariaProps }) => (
                      <button
                        ref={ref}
                        type="button"
                        className="zf-var-trigger"
                        onClick={toggle}
                        {...ariaProps}
                      >
                        <Braces size={12} strokeWidth={1.6} />
                        <span>变量</span>
                      </button>
                    )}
                    items={[
                      ...DYNAMIC_TEMPLATE_VARS.map((v) => ({
                        id: v.token,
                        label: v.label,
                        meta: <code className="zf-mono">{v.token}</code>,
                        onSelect: () => insertBriefToken(v.token),
                      })),
                      ...workflowInputKeys.map((key) => {
                        const token = `{{inputs.${key}}}`;
                        return {
                          id: `input:${key}`,
                          label: <span className="zf-mono">inputs.{key}</span>,
                          meta: <code className="zf-mono">输入</code>,
                          onSelect: () => insertBriefToken(token),
                        };
                      }),
                    ]}
                  />
                ) : undefined
              }
            >
              <Textarea
                rows={3}
                value={node.prompt_brief ?? ""}
                disabled={readOnly}
                placeholder="补充该节点的专属执行指令（可选）"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.prompt_brief = val.trim() ? val : undefined;
                  });
                }}
              />
            </Field>
          </StudioSection>

          {/* 执行角色 */}
          <StudioSection
            title="执行角色"
            collapsible={false}
            action={
              onEditAgent ? (
                <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  {resolvedAgent && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title={
                        isReadonlyPluginAgent(resolvedAgent)
                          ? "只读查看智能体"
                          : "编辑该智能体"
                      }
                      onClick={() => onEditAgent(resolvedAgent, "edit")}
                    >
                      <Pencil size={14} strokeWidth={1.6} />
                      {isReadonlyPluginAgent(resolvedAgent) ? "查看" : "编辑"}
                    </Button>
                  )}
                  {!readOnly && (
                    <Button
                      variant="ghost"
                      size="xs"
                      title={resolvedAgent ? "基于当前角色派生" : "新建角色"}
                      onClick={() =>
                        onEditAgent(resolvedAgent ?? null, resolvedAgent ? "clone" : "create")
                      }
                    >
                      {resolvedAgent ? (
                        <Copy size={14} strokeWidth={1.6} />
                      ) : (
                        <Plus size={14} strokeWidth={1.6} />
                      )}
                      {resolvedAgent ? "派生" : "新建"}
                    </Button>
                  )}
                </div>
              ) : undefined
            }
          >
            {isWorkflow && (
              <Field
                label="子工作流执行模式"
                hint="可独立覆写此子图的调度方式，默认为继承顶层"
              >
                <Select
                  aria-label="子工作流执行模式"
                  value={node.orchestration_mode ?? node.workflow?.orchestration_mode ?? ""}
                  disabled={readOnly}
                  onChange={(e) => {
                    const val = e.target.value as OrchestrationMode | "";
                    onMutateNode((t) => {
                      if (val) {
                        t.orchestration_mode = val;
                        t.workflow = t.workflow ?? createDefaultSubWorkflow(t.order || 1);
                        t.workflow.orchestration_mode = val;
                      } else {
                        delete t.orchestration_mode;
                        if (t.workflow) delete t.workflow.orchestration_mode;
                      }
                    });
                  }}
                >
                  <option value="">继承顶层工作流</option>
                  <option value="deterministic">确定性直推（deterministic）</option>
                  <option value="supervised">波次监督（supervised）</option>
                  <option value="autonomous">全自主编排（autonomous）</option>
                </Select>
              </Field>
            )}

            <Field label={isWorkflow ? "子流编排 Agent" : "Agent"}>
              <Select
                value={selectAgentValue}
                disabled={readOnly}
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    if (isWorkflow) {
                      t.workflow = t.workflow ?? createDefaultSubWorkflow(t.order || 1);
                      t.workflow.orchestrator = {
                        ...(t.workflow.orchestrator ?? { agent: DEFAULT_ORCHESTRATOR_AGENT }),
                        agent: val || DEFAULT_ORCHESTRATOR_AGENT,
                      };
                    } else {
                      t.agent = val || undefined;
                    }
                  });
                }}
              >
                {!isWorkflow && <option value="">跟随会话</option>}
                {selectAgentValue && !agents.some((a) => a.id === selectAgentValue) && (
                  <option value={selectAgentValue}>
                    {selectAgentValue.startsWith("agents/")
                      ? `${selectAgentValue}（包内置）`
                      : `${selectAgentValue}（未定义）`}
                  </option>
                )}
                {sortedAgents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} · {a.id}
                  </option>
                ))}
              </Select>
            </Field>

            {/* 标志细节：6px 主题色圆点标记覆写状态 */}
            <div className="zf-override-group">
              <div className="zf-override-group-head">
                <button
                  type="button"
                  className="zf-override-group-toggle"
                  aria-expanded={showOverridePanel}
                  onClick={() => setShowOverridePanel((prev) => !prev)}
                >
                  {showOverridePanel ? (
                    <ChevronDown size={14} strokeWidth={1.6} />
                  ) : (
                    <ChevronRight size={14} strokeWidth={1.6} />
                  )}
                  <span>模型与技能覆写</span>
                  {hasNodeOverrides && <span className="zf-override-dot" title="当前节点已覆写" />}
                </button>
                {hasNodeOverrides && !readOnly ? (
                  <button
                    type="button"
                    className="zf-override-reset-btn"
                    onClick={resetAllOverrides}
                  >
                    <RotateCcw size={12} strokeWidth={1.6} /> 还原
                  </button>
                ) : (
                  <span className="zf-override-group-status">
                    {hasNodeOverrides ? "已覆写" : "跟随会话"}
                  </span>
                )}
              </div>

              {showOverridePanel && (
                <div
                  className={`zf-override-group-body ${
                    hasNodeOverrides ? "is-overridden" : ""
                  }`.trim()}
                >
                  <div className="zf-form-grid-2">
                    <Field label="运行时">
                      <Select
                        value={nodeOverrideRuntime}
                        disabled={readOnly}
                        onChange={(e) => {
                          const val = e.target.value;
                          onMutateNode((t) => {
                            t.runtime = val || undefined;
                            if (!val) {
                              delete t.model;
                              delete t.reasoning_effort;
                            }
                          });
                        }}
                      >
                        <option value="">跟随会话</option>
                        {runtimeConfigs
                          .filter((r) => r.enabled || r.runtime_id === nodeOverrideRuntime)
                          .map((r) => (
                            <option key={r.runtime_id} value={r.runtime_id}>
                              {r.display_name}
                            </option>
                          ))}
                      </Select>
                    </Field>

                    <Field label="模型">
                      <Select
                        value={nodeOverrideModel}
                        disabled={readOnly}
                        onChange={(e) => {
                          const val = e.target.value;
                          onMutateNode((t) => {
                            t.model = val || undefined;
                            if (!val) delete t.reasoning_effort;
                          });
                        }}
                      >
                        <option value="">跟随会话</option>
                        {nodeOverrideModel &&
                          !scannedModels.some((m) => m.id === nodeOverrideModel) && (
                            <option value={nodeOverrideModel}>{nodeOverrideModel}</option>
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
                      <Select
                        value={nodeOverrideEffort}
                        disabled={readOnly}
                        onChange={(e) => {
                          const val = e.target.value;
                          onMutateNode((t) => {
                            t.reasoning_effort = val || undefined;
                          });
                        }}
                      >
                        <option value="">跟随会话</option>
                        {supportedEfforts.map((lv) => (
                          <option key={lv} value={lv}>
                            {lv}
                          </option>
                        ))}
                      </Select>
                    </Field>
                  )}

                  <AssetPickerList
                    compact
                    label="追加 Skills"
                    items={skillPickerItems}
                    selectedIds={nodeSkills}
                    disabled={readOnly}
                    searchPlaceholder="搜索 Skill"
                    emptyText="未追加"
                    onChange={(next) => {
                      onMutateNode((t) => {
                        t.skills = next.length > 0 ? next : undefined;
                      });
                    }}
                  />
                </div>
              )}
            </div>

            <EffectiveConfigWaterfall
              compact
              input={{
                workspace_id: activeWorkspaceId,
                agent_ref: rawBoundAgent || null,
                node_runtime: node.runtime ?? null,
                node_model: node.model ?? null,
                node_reasoning_effort: node.reasoning_effort ?? null,
                node_skills: node.skills ?? [],
                node_mcp: node.mcp ?? [],
                node_prompt_brief: node.prompt_brief ?? null,
              }}
            />
          </StudioSection>

          {/* 交付与评审 */}
          <StudioSection
            title="交付与评审"
            badge={
              artifacts.length > 0 ? (
                <span className="zf-subtab-count">{artifacts.length}</span>
              ) : undefined
            }
            action={
              !readOnly ? (
                <Button variant="ghost" size="xs" onClick={handleAddArtifact}>
                  <Plus size={14} strokeWidth={1.6} /> 添加
                </Button>
              ) : undefined
            }
            defaultOpen={artifacts.length > 0 || reviewGateEnabled}
          >
            {artifacts.length === 0 ? (
              <div className="zf-studio-empty-hint">暂无交付产物</div>
            ) : (
              <div className="zf-compact-list">
                {artifacts.map((art, idx) => {
                  const isOpen = expandedArtIdx === idx;
                  const pathOk = isValidSafeRelPath(art.path);
                  const tplOk = !art.template?.trim() || isValidSafeRelPath(art.template);
                  return (
                    <div key={idx} className="zf-compact-item">
                      <div className="zf-compact-item-head">
                        <button
                          type="button"
                          className="zf-compact-item-toggle"
                          aria-expanded={isOpen}
                          onClick={() =>
                            setExpandedArtIdx((prev) => (prev === idx ? null : idx))
                          }
                        >
                          {isOpen ? (
                            <ChevronDown size={14} strokeWidth={1.6} />
                          ) : (
                            <ChevronRight size={14} strokeWidth={1.6} />
                          )}
                          <span className="zf-compact-item-name">
                            {art.name || "未命名"}
                          </span>
                          <span className="zf-compact-item-meta zf-mono">
                            {art.path}
                          </span>
                          {art.required !== false && (
                            <span className="zf-compact-item-tag">必填</span>
                          )}
                        </button>
                        {!readOnly && (
                          <button
                            type="button"
                            className="zf-compact-item-del"
                            aria-label="删除产物"
                            onClick={() => {
                              if (expandedArtIdx === idx) setExpandedArtIdx(null);
                              onMutateNode((t) => {
                                const removedName = t.artifacts?.[idx]?.name;
                                const next = (t.artifacts ?? []).filter((_, i) => i !== idx);
                                t.artifacts = next.length > 0 ? next : undefined;
                                if (removedName && t.review_gate) {
                                  t.review_gate = {
                                    ...t.review_gate,
                                    artifacts: t.review_gate.artifacts.filter(
                                      (a) => a !== removedName
                                    ),
                                  };
                                }
                              });
                            }}
                          >
                            <Trash2 size={14} strokeWidth={1.6} />
                          </button>
                        )}
                      </div>

                      {isOpen && (
                        <div className="zf-compact-item-body">
                          <div className="zf-form-grid-2">
                            <Field label="标识">
                              <Input
                                className="zf-mono"
                                value={art.name}
                                disabled={readOnly}
                                placeholder="prd"
                                onChange={(e) => {
                                  const val = e.target.value;
                                  onMutateNode((t) => {
                                    const list = [...(t.artifacts ?? [])];
                                    const oldName = list[idx]?.name;
                                    if (list[idx]) list[idx] = { ...list[idx], name: val };
                                    t.artifacts = list;
                                    // 同步更新评审门禁中的产物名引用
                                    if (t.review_gate && oldName && oldName !== val) {
                                      const nextVal = val.trim();
                                      const mapped = nextVal
                                        ? t.review_gate.artifacts.map((a) =>
                                            a === oldName ? nextVal : a
                                          )
                                        : t.review_gate.artifacts.filter((a) => a !== oldName);
                                      t.review_gate = {
                                        ...t.review_gate,
                                        artifacts: Array.from(new Set(mapped.filter(Boolean))),
                                      };
                                    }
                                  });
                                }}
                              />
                            </Field>
                            <Field label="类型">
                              <Select
                                value={art.type}
                                disabled={readOnly}
                                onChange={(e) => {
                                  const nextType = e.target.value as ArtifactType;
                                  onMutateNode((t) => {
                                    const list = [...(t.artifacts ?? [])];
                                    if (list[idx]) {
                                      list[idx] = {
                                        ...list[idx],
                                        type: nextType,
                                        template:
                                          nextType === "markdown" || nextType === "data"
                                            ? list[idx].template
                                            : undefined,
                                      };
                                    }
                                    t.artifacts = list;
                                  });
                                }}
                              >
                                <option value="markdown">Markdown</option>
                                <option value="code">代码补丁</option>
                                <option value="data">结构化数据</option>
                                <option value="binary">二进制</option>
                              </Select>
                            </Field>
                          </div>

                          <Field
                            label="路径"
                            hint={!pathOk ? "须为安全相对路径" : undefined}
                          >
                            <Input
                              className="zf-mono"
                              value={art.path}
                              disabled={readOnly}
                              placeholder="review/prd.md"
                              onChange={(e) => {
                                const val = e.target.value;
                                onMutateNode((t) => {
                                  const list = [...(t.artifacts ?? [])];
                                  if (list[idx]) list[idx] = { ...list[idx], path: val };
                                  t.artifacts = list;
                                });
                              }}
                            />
                          </Field>

                          {art.type === "markdown" && (
                            <Field
                              label="校验模板"
                              hint={!tplOk ? "须为安全相对路径" : undefined}
                            >
                              <Input
                                className="zf-mono"
                                value={art.template ?? ""}
                                disabled={readOnly}
                                placeholder="templates/prd.md（可选）"
                                onChange={(e) => {
                                  const val = e.target.value;
                                  onMutateNode((t) => {
                                    const list = [...(t.artifacts ?? [])];
                                    if (list[idx]) {
                                      list[idx] = {
                                        ...list[idx],
                                        template: val.trim() ? val : undefined,
                                      };
                                    }
                                    t.artifacts = list;
                                  });
                                }}
                              />
                            </Field>
                          )}

                          <Field label="说明">
                            <Input
                              value={art.description ?? ""}
                              disabled={readOnly}
                              placeholder="交付件用途与内容要求（可选）"
                              onChange={(e) => {
                                const val = e.target.value;
                                onMutateNode((t) => {
                                  const list = [...(t.artifacts ?? [])];
                                  if (list[idx]) {
                                    list[idx] = {
                                      ...list[idx],
                                      description: val.trim() ? val : undefined,
                                    };
                                  }
                                  t.artifacts = list;
                                });
                              }}
                            />
                          </Field>

                          <SwitchRow
                            label="必填交付件"
                            checked={art.required !== false}
                            disabled={readOnly}
                            onChange={(checked) => {
                              onMutateNode((t) => {
                                const list = [...(t.artifacts ?? [])];
                                if (list[idx]) {
                                  list[idx] = {
                                    ...list[idx],
                                    required: checked ? undefined : false,
                                  };
                                }
                                t.artifacts = list;
                              });
                            }}
                          />

                          <SwitchRow
                            label="需人工审核"
                            checked={Boolean(
                              art.review_required ||
                                (art.name.trim() && reviewArtifacts.includes(art.name.trim()))
                            )}
                            disabled={readOnly}
                            onChange={(checked) => {
                              onMutateNode((t) => {
                                const list = [...(t.artifacts ?? [])];
                                const artName = list[idx]?.name?.trim() ?? "";
                                if (list[idx]) {
                                  list[idx] = {
                                    ...list[idx],
                                    review_required: checked ? true : undefined,
                                  };
                                }
                                t.artifacts = list;
                                if (!artName) return;
                                const baseGate = t.review_gate ?? t.human_review;
                                if (checked) {
                                  const curList = baseGate?.artifacts ?? [];
                                  const nextList = Array.from(new Set([...curList, artName]));
                                  t.review_gate = {
                                    ...(baseGate ?? { required: true }),
                                    artifacts: nextList,
                                    required: baseGate?.required ?? true,
                                  };
                                  delete t.human_review;
                                } else if (baseGate) {
                                  const nextList = (baseGate.artifacts ?? []).filter(
                                    (a) => a !== artName
                                  );
                                  t.review_gate = {
                                    ...baseGate,
                                    artifacts: nextList,
                                  };
                                  delete t.human_review;
                                }
                              });
                            }}
                          />
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            )}

            <div className="zf-studio-divider" />

            <SwitchRow
              label="人工评审"
              checked={reviewGateEnabled}
              disabled={readOnly}
              onChange={(enabled) => {
                onMutateNode((t) => {
                  if (enabled) {
                    const base = t.review_gate ?? t.human_review;
                    t.review_gate = {
                      ...(base ?? {}),
                      artifacts: (t.artifacts ?? []).map((a) => a.name).filter(Boolean),
                      required: true,
                      title: base?.title ?? `请评审「${t.name}」产物`,
                    };
                    delete t.human_review;
                  } else {
                    delete t.review_gate;
                    delete t.human_review;
                    if (t.artifacts) {
                      t.artifacts = t.artifacts.map((a) => ({
                        ...a,
                        review_required: undefined,
                      }));
                    }
                  }
                });
              }}
            />

            <div className="zf-studio-empty-hint">
              人工审核由节点 Agent 主动通过 <code className="zf-mono">zf_review_request</code> 发起，
              <code className="zf-mono">zf node finish</code> 自动核验审核交付件
            </div>

            {reviewGateEnabled && effectiveReviewGate && (
              <div className="zf-override-group-body">
                <SwitchRow
                  label="强制阻塞"
                  checked={effectiveReviewGate.required}
                  disabled={readOnly}
                  onChange={(checked) => {
                    onMutateNode((t) => {
                      const base = t.review_gate ?? t.human_review;
                      if (base) {
                        t.review_gate = { ...base, required: checked };
                        delete t.human_review;
                      }
                    });
                  }}
                />

                <Field label="评审标题">
                  <Input
                    value={effectiveReviewGate.title ?? ""}
                    disabled={readOnly}
                    placeholder="请评审技术方案"
                    onChange={(e) => {
                      const val = e.target.value;
                      onMutateNode((t) => {
                        const base = t.review_gate ?? t.human_review;
                        if (base) {
                          t.review_gate = {
                            ...base,
                            title: val.trim() ? val : undefined,
                          };
                          delete t.human_review;
                        }
                      });
                    }}
                  />
                </Field>

                <Field label="评审检查清单">
                  <Textarea
                    rows={2}
                    value={checklistDraft}
                    disabled={readOnly}
                    placeholder="每行一条供人类评审员核对的检查项（可选）"
                    onChange={(e) => {
                      const val = e.target.value;
                      setChecklistDraft(val);
                      const lines = val.split("\n").map((s) => s.trim()).filter(Boolean);
                      onMutateNode((t) => {
                        const base = t.review_gate ?? t.human_review;
                        if (base) {
                          t.review_gate = {
                            ...base,
                            checklist: lines.length > 0 ? lines : undefined,
                          };
                          delete t.human_review;
                        }
                      });
                    }}
                  />
                </Field>

                <Field label="评审产物">
                  {artifacts.filter((a) => a.name.trim()).length > 0 && (
                    <div className="zf-compact-list">
                      {artifacts
                        .filter((a) => a.name.trim())
                        .map((a) => {
                          const active = reviewArtifacts.includes(a.name);
                          return (
                            <Checkbox
                              key={a.name}
                              checked={active}
                              disabled={readOnly}
                              label={<span className="zf-mono">{a.name}</span>}
                              onChange={() => toggleReviewArtifact(a.name)}
                            />
                          );
                        })}
                    </div>
                  )}
                  {!readOnly && (
                    <div className="zf-studio-inline-add">
                      <Input
                        className="zf-mono"
                        value={customReviewArt}
                        placeholder="补充上游产物名"
                        onChange={(e) => setCustomReviewArt(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && customReviewArt.trim()) {
                            e.preventDefault();
                            toggleReviewArtifact(customReviewArt);
                            setCustomReviewArt("");
                          }
                        }}
                      />
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={!customReviewArt.trim()}
                        onClick={() => {
                          toggleReviewArtifact(customReviewArt);
                          setCustomReviewArt("");
                        }}
                      >
                        添加
                      </Button>
                    </div>
                  )}
                </Field>
              </div>
            )}
          </StudioSection>
        </>
      ) : activeTab === "plugin" ? (
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          {pluginInspectorSlots.map((slot) => {
            const slotKey = `${slot.plugin_name}:${slot.slot_id}`;
            return (
              <StudioSection
                key={slotKey}
                title={slot.title}
                badge={
                  <Badge variant="neutral" mono>
                    {slot.plugin_name}
                  </Badge>
                }
                action={
                  <Button
                    variant="ghost"
                    size="icon"
                    title={`刷新「${slot.title}」`}
                    aria-label={`刷新 ${slot.title}`}
                    onClick={() =>
                      setInspectorSlotRefreshTokens((prev) => ({
                        ...prev,
                        [slotKey]: (prev[slotKey] ?? 0) + 1,
                      }))
                    }
                  >
                    <RefreshCw size={13} strokeWidth={1.5} />
                  </Button>
                }
                collapsible={false}
              >
                <PluginSlotHost
                  hostId={LOCAL_HOST_ID}
                  slot={slot}
                  compact
                  showHeader={false}
                  externalRefreshToken={inspectorSlotRefreshTokens[slotKey] ?? 0}
                  context={{
                    workspaceId: activeWorkspaceId,
                    nodeId: node.id,
                    nodeName: node.name,
                    nodeKind: kind,
                    pluginNodeType: node.plugin_node_type ?? null,
                  }}
                />
              </StudioSection>
            );
          })}
        </div>
      ) : (
        <>
          {/* 策略页签 1：动态裂化 */}
          <StudioSection
            title="动态裂化"
            collapsible={false}
            action={
              <Switch
                checked={Boolean(node.dynamic)}
                disabled={readOnly}
                ariaLabel="启用动态裂化"
                onChange={(checked) => {
                  onMutateNode((t) => {
                    t.dynamic = checked || undefined;
                    if (!checked) {
                      delete t.plan_source;
                      delete t.constraints;
                    }
                  });
                }}
              />
            }
          >
            {!node.dynamic ? (
              <div className="zf-studio-empty-hint">
                开启后可按上游计划自动拆分为并发子任务
              </div>
            ) : (
              <>
                <Field
                  label="计划来源"
                  hint={
                    planSourceInvalid
                      ? "须为 节点.产物"
                      : !readOnly && upstreamArtifactRefs.length > 0
                      ? (
                          <DropdownMenu
                            align="end"
                            ariaLabel="选择上游计划来源"
                            minWidth={240}
                            trigger={({ ref, toggle, ariaProps }) => (
                              <button
                                ref={ref}
                                type="button"
                                className="zf-var-trigger"
                                onClick={toggle}
                                {...ariaProps}
                              >
                                选择上游
                              </button>
                            )}
                            items={upstreamArtifactRefs.map((opt) => ({
                              id: opt.ref,
                              label: <span className="zf-mono">{opt.ref}</span>,
                              meta: opt.nodeName,
                              onSelect: () => {
                                onMutateNode((t) => {
                                  t.plan_source = opt.ref;
                                });
                              },
                            }))}
                          />
                        )
                      : undefined
                  }
                >
                  <Input
                    className="zf-mono"
                    value={planSourceVal}
                    disabled={readOnly}
                    placeholder="task-split.task-plan"
                    onChange={(e) => {
                      const val = e.target.value;
                      onMutateNode((t) => {
                        t.plan_source = val.trim() ? val : undefined;
                      });
                    }}
                  />
                </Field>

                <div className="zf-form-grid-2">
                  <Field label="子任务上限">
                    <Input
                      type="number"
                      className="zf-mono"
                      min={1}
                      disabled={readOnly}
                      value={String(node.constraints?.max_nodes ?? 25)}
                      onChange={(e) => {
                        const num = Number.parseInt(e.target.value, 10);
                        onMutateNode((t) => {
                          t.constraints = t.constraints ?? {};
                          t.constraints.max_nodes = Number.isNaN(num) ? 25 : Math.max(1, num);
                        });
                      }}
                    />
                  </Field>
                  <Field label="并行度上限">
                    <Input
                      type="number"
                      className="zf-mono"
                      min={1}
                      disabled={readOnly}
                      value={String(node.constraints?.max_concurrency ?? 3)}
                      onChange={(e) => {
                        const num = Number.parseInt(e.target.value, 10);
                        onMutateNode((t) => {
                          t.constraints = t.constraints ?? {};
                          t.constraints.max_concurrency = Number.isNaN(num)
                            ? 3
                            : Math.max(1, num);
                        });
                      }}
                    />
                  </Field>
                </div>

                <Field label="Worktree 隔离">
                  <Select
                    value={node.worktree ?? "inherit"}
                    disabled={readOnly}
                    onChange={(e) => {
                      const val = e.target.value as WorktreeMode;
                      onMutateNode((t) => {
                        t.worktree = val === "inherit" ? undefined : val;
                      });
                    }}
                  >
                    <option value="inherit">跟随会话</option>
                    <option value="isolated">独立隔离</option>
                    <option value="none">共享目录</option>
                  </Select>
                </Field>

                <SwitchRow
                  label="展开前人工审批"
                  checked={node.constraints?.approve_plan_before_expand ?? false}
                  disabled={readOnly}
                  onChange={(checked) => {
                    onMutateNode((t) => {
                      t.constraints = t.constraints ?? {};
                      t.constraints.approve_plan_before_expand = checked;
                    });
                  }}
                />

                <SwitchRow
                  label="强制无环校验"
                  checked={node.constraints?.require_acyclic ?? true}
                  disabled={readOnly}
                  onChange={(checked) => {
                    onMutateNode((t) => {
                      t.constraints = t.constraints ?? {};
                      t.constraints.require_acyclic = checked;
                    });
                  }}
                />

                <AssetPickerList
                  compact
                  label="允许的 Agent"
                  items={agentPickerItems}
                  selectedIds={allowedAgents}
                  disabled={readOnly}
                  searchPlaceholder="搜索 Agent"
                  emptyText="不限制（允许全部）"
                  onChange={(next) => {
                    onMutateNode((t) => {
                      t.constraints = t.constraints ?? {};
                      t.constraints.allowed_agents = next.length > 0 ? next : undefined;
                    });
                  }}
                />
              </>
            )}
          </StudioSection>

          {/* 策略页签 2：流控与依赖 */}
          <StudioSection title="流控与依赖" collapsible={false}>
            <div className={node.dynamic ? undefined : "zf-form-grid-2"}>
              <Field label="汇聚策略">
                <Select
                  value={node.join_policy ?? "all_success"}
                  disabled={readOnly}
                  onChange={(e) => {
                    const val = e.target.value as JoinPolicy;
                    onMutateNode((t) => {
                      t.join_policy = val === "all_success" ? undefined : val;
                    });
                  }}
                >
                  <option value="all_success">全部成功</option>
                  <option value="fail_fast">快速失败</option>
                  <option value="allow_partial_success">允许部分成功</option>
                </Select>
              </Field>

              {!node.dynamic && (
                <Field label="Worktree 隔离">
                  <Select
                    value={node.worktree ?? "inherit"}
                    disabled={readOnly}
                    onChange={(e) => {
                      const val = e.target.value as WorktreeMode;
                      onMutateNode((t) => {
                        t.worktree = val === "inherit" ? undefined : val;
                      });
                    }}
                  >
                    <option value="inherit">跟随会话</option>
                    <option value="isolated">独立隔离</option>
                    <option value="none">共享目录</option>
                  </Select>
                </Field>
              )}
            </div>

            <Field label="条件表达式">
              <Input
                className="zf-mono"
                value={node.when ?? ""}
                disabled={readOnly}
                placeholder="inputs.enable_test == true"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.when = val.trim() ? val : undefined;
                  });
                }}
              />
            </Field>

            <Field label="前置依赖">
              {incomingDeps.length === 0 ? (
                <span className="zf-studio-empty-inline">无</span>
              ) : (
                <div className="zf-studio-chip-row">
                  {incomingDeps.map((depId) => {
                    const depNode = scopeNodes.find((n) => n.id === depId);
                    return (
                      <Badge key={depId} variant="neutral" mono>
                        {depNode ? `${depNode.name} · ${depId}` : depId}
                      </Badge>
                    );
                  })}
                </div>
              )}
            </Field>
          </StudioSection>

          {/* 策略页签 2b：推进闸门与正交能力锁（v7.0） */}
          {!isWorkflow && (
            <StudioSection title="推进闸门与能力锁" defaultOpen={Boolean(node.gate || node.capabilities || node.role_contract)}>
              <div className="zf-form-grid-2">
                <Field label="推进闸门">
                  <Select
                    aria-label="节点推进闸门"
                    value={node.gate ?? "auto"}
                    disabled={readOnly}
                    onChange={(e) => {
                      const val = e.target.value as NodeGate;
                      onMutateNode((t) => {
                        t.gate = val === "auto" ? undefined : val;
                      });
                    }}
                  >
                    <option value="auto">自动推进（auto）</option>
                    <option value="orchestrator">唤醒编排（orchestrator）</option>
                  </Select>
                </Field>
                <Field label="环境隔离">
                  <Select
                    aria-label="节点环境隔离策略"
                    value={node.capabilities?.isolation ?? ""}
                    disabled={readOnly}
                    onChange={(e) => {
                      const val = e.target.value as IsolationMode | "";
                      onMutateNode((t) => {
                        t.capabilities = { ...(t.capabilities ?? {}) };
                        if (val) t.capabilities.isolation = val;
                        else delete t.capabilities.isolation;
                        if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                      });
                    }}
                  >
                    <option value="">默认</option>
                    <option value="none">无隔离（none）</option>
                    <option value="stage_dir">暂存目录（stage_dir）</option>
                    <option value="git_worktree">Git 工作树（git_worktree）</option>
                    <option value="sandbox">沙箱（sandbox）</option>
                  </Select>
                </Field>
              </div>

              <div className="zf-form-grid-2">
                <Field label="Shell 权限">
                  <Select
                    aria-label="Shell 权限模式"
                    value={node.capabilities?.shell_mode ?? ""}
                    disabled={readOnly}
                    onChange={(e) => {
                      const val = e.target.value as ShellMode | "";
                      onMutateNode((t) => {
                        t.capabilities = { ...(t.capabilities ?? {}) };
                        if (val) t.capabilities.shell_mode = val;
                        else delete t.capabilities.shell_mode;
                        if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                      });
                    }}
                  >
                    <option value="">默认（继承 Agent）</option>
                    <option value="none">禁用（none）</option>
                    <option value="zf_only">仅 zf CLI（zf_only）</option>
                    <option value="readonly">只读命令（readonly）</option>
                    <option value="isolated">隔离目录（isolated）</option>
                    <option value="full">完整 Shell（full）</option>
                  </Select>
                </Field>
                <Field label="写入作用域">
                  <Select
                    aria-label="文件写入作用域"
                    value={node.capabilities?.write_scope ?? ""}
                    disabled={readOnly}
                    onChange={(e) => {
                      const val = e.target.value as WriteScope | "";
                      onMutateNode((t) => {
                        t.capabilities = { ...(t.capabilities ?? {}) };
                        if (val) t.capabilities.write_scope = val;
                        else delete t.capabilities.write_scope;
                        if (val !== "scoped_paths") delete t.capabilities.write_paths;
                        if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                      });
                    }}
                  >
                    <option value="">默认（继承 Agent）</option>
                    <option value="none">禁止写入（none）</option>
                    <option value="stage_only">仅暂存区（stage_only）</option>
                    <option value="scoped_paths">限定路径（scoped_paths）</option>
                    <option value="isolated">隔离工作区（isolated）</option>
                    <option value="workspace">全工作区（workspace）</option>
                  </Select>
                </Field>
              </div>

              {node.capabilities?.write_scope === "scoped_paths" && (
                <Field label="允许写入路径前缀" hint="逗号或换行分隔，支持相对路径">
                  <Textarea
                    rows={2}
                    className="zf-mono"
                    disabled={readOnly}
                    value={(node.capabilities?.write_paths ?? []).join("\n")}
                    placeholder={"crates/zf-engine/src\napps/desktop/src"}
                    onChange={(e) => {
                      const list = e.target.value
                        .split(/[\r\n,]+/)
                        .map((s) => s.trim())
                        .filter(Boolean);
                      onMutateNode((t) => {
                        t.capabilities = { ...(t.capabilities ?? {}) };
                        if (list.length > 0) t.capabilities.write_paths = list;
                        else delete t.capabilities.write_paths;
                      });
                    }}
                  />
                </Field>
              )}

              <div className="zf-form-grid-2">
                <Field label="探索预警阈值">
                  <Input
                    type="number"
                    className="zf-mono"
                    min={1}
                    disabled={readOnly}
                    placeholder="如 12"
                    value={
                      node.capabilities?.read_budget?.warn_at !== undefined
                        ? String(node.capabilities.read_budget.warn_at)
                        : ""
                    }
                    onChange={(e) => {
                      const raw = e.target.value.trim();
                      const num = Number.parseInt(raw, 10);
                      onMutateNode((t) => {
                        t.capabilities = { ...(t.capabilities ?? {}) };
                        const rb = { ...(t.capabilities.read_budget ?? {}) };
                        if (!raw || Number.isNaN(num)) delete rb.warn_at;
                        else rb.warn_at = Math.max(1, num);
                        if (Object.keys(rb).length > 0) t.capabilities.read_budget = rb;
                        else delete t.capabilities.read_budget;
                        if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                      });
                    }}
                  />
                </Field>
                <Field label="探索硬上限">
                  <Input
                    type="number"
                    className="zf-mono"
                    min={1}
                    disabled={readOnly}
                    placeholder="如 20"
                    value={
                      node.capabilities?.read_budget?.max_tool_calls !== undefined
                        ? String(node.capabilities.read_budget.max_tool_calls)
                        : ""
                    }
                    onChange={(e) => {
                      const raw = e.target.value.trim();
                      const num = Number.parseInt(raw, 10);
                      onMutateNode((t) => {
                        t.capabilities = { ...(t.capabilities ?? {}) };
                        const rb = { ...(t.capabilities.read_budget ?? {}) };
                        if (!raw || Number.isNaN(num)) delete rb.max_tool_calls;
                        else rb.max_tool_calls = Math.max(1, num);
                        if (Object.keys(rb).length > 0) t.capabilities.read_budget = rb;
                        else delete t.capabilities.read_budget;
                        if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                      });
                    }}
                  />
                </Field>
              </div>

              <Field label="角色唯一职责（role_contract.mission）">
                <Input
                  disabled={readOnly}
                  value={node.role_contract?.mission ?? ""}
                  placeholder="一句话说明本节点的唯一产出边界"
                  onChange={(e) => {
                    const val = e.target.value;
                    onMutateNode((t) => {
                      const rc = { ...(t.role_contract ?? {}) };
                      if (val.trim()) rc.mission = val;
                      else delete rc.mission;
                      if (Object.keys(rc).length > 0) t.role_contract = rc;
                      else delete t.role_contract;
                    });
                  }}
                />
              </Field>
              <Field label="明确禁区（每行一条）">
                <Textarea
                  rows={2}
                  disabled={readOnly}
                  value={(node.role_contract?.forbidden ?? []).join("\n")}
                  placeholder={"禁止直接修改下游业务代码\n禁止绕过人工审核"}
                  onChange={(e) => {
                    const list = e.target.value
                      .split(/\r?\n/)
                      .map((s) => s.trim())
                      .filter(Boolean);
                    onMutateNode((t) => {
                      const rc = { ...(t.role_contract ?? {}) };
                      if (list.length > 0) rc.forbidden = list;
                      else delete rc.forbidden;
                      if (Object.keys(rc).length > 0) t.role_contract = rc;
                      else delete t.role_contract;
                    });
                  }}
                />
              </Field>
            </StudioSection>
          )}

          {/* 策略页签 2c：上游消费契约（consumes，v7.0） */}
          {!isWorkflow && (
            <StudioSection
              title="上游消费契约（consumes）"
              badge={<span className="zf-subtab-count zf-tabular">{node.consumes?.length ?? 0}</span>}
              defaultOpen={Boolean(node.consumes?.length)}
              action={
                !readOnly ? (
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() =>
                      onMutateNode((t) => {
                        const list = [...(t.consumes ?? [])];
                        list.push({
                          from: upstreamArtifactRefs[0]?.ref ?? "",
                          inject: "handoff",
                        });
                        t.consumes = list;
                      })
                    }
                  >
                    <Plus size={14} strokeWidth={1.6} /> 添加
                  </Button>
                ) : undefined
              }
            >
              {(node.consumes?.length ?? 0) === 0 ? (
                <div className="zf-studio-empty-hint">默认按上游依赖边自动注入交接摘要</div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {(node.consumes ?? []).map((item, idx) => {
                    const hasRefMatch = upstreamArtifactRefs.some((r) => r.ref === item.from);
                    return (
                      <div
                        key={idx}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                          padding: 8,
                          border: "1px solid var(--zf-border-subtle)",
                          borderRadius: "var(--zf-radius-md)",
                          background: "var(--zf-bg-surface)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                          <span className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                            #{idx + 1} 上游交付件
                          </span>
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                            <Switch
                              checked={Boolean(item.optional)}
                              disabled={readOnly}
                              ariaLabel={`消费项 ${idx + 1} 是否可选`}
                              onChange={(opt) =>
                                onMutateNode((t) => {
                                  const list = [...(t.consumes ?? [])];
                                  if (!list[idx]) return;
                                  const next: StudioConsumeSpec = { ...list[idx] };
                                  if (opt) next.optional = true;
                                  else delete next.optional;
                                  list[idx] = next;
                                  t.consumes = list;
                                })
                              }
                            />
                            <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-secondary)" }}>
                              可选
                            </span>
                            {!readOnly && (
                              <button
                                type="button"
                                className="zf-compact-item-del"
                                title="删除消费项"
                                aria-label="删除消费项"
                                onClick={() =>
                                  onMutateNode((t) => {
                                    const list = (t.consumes ?? []).filter((_, i) => i !== idx);
                                    if (list.length > 0) t.consumes = list;
                                    else delete t.consumes;
                                  })
                                }
                              >
                                <Trash2 size={14} strokeWidth={1.6} />
                              </button>
                            )}
                          </div>
                        </div>

                        <div className="zf-form-grid-2">
                          <Field label="选择上游">
                            <Select
                              aria-label={`选择上游交付件 ${idx + 1}`}
                              value={hasRefMatch ? item.from : ""}
                              disabled={readOnly}
                              onChange={(e) => {
                                const val = e.target.value;
                                if (!val) return;
                                onMutateNode((t) => {
                                  const list = [...(t.consumes ?? [])];
                                  if (list[idx]) list[idx] = { ...list[idx], from: val };
                                  t.consumes = list;
                                });
                              }}
                            >
                              <option value="">手动输入</option>
                              {upstreamArtifactRefs.map((r) => (
                                <option key={r.ref} value={r.ref}>
                                  {r.nodeName} · {r.artifactName}
                                </option>
                              ))}
                            </Select>
                          </Field>
                          <Field label="注入粒度">
                            <Select
                              aria-label={`注入粒度 ${idx + 1}`}
                              value={item.inject ?? "handoff"}
                              disabled={readOnly}
                              onChange={(e) => {
                                const val = e.target.value as NonNullable<StudioConsumeSpec["inject"]>;
                                onMutateNode((t) => {
                                  const list = [...(t.consumes ?? [])];
                                  if (!list[idx]) return;
                                  const next: StudioConsumeSpec = { ...list[idx], inject: val };
                                  if (val !== "section") delete next.section;
                                  list[idx] = next;
                                  t.consumes = list;
                                });
                              }}
                            >
                              <option value="handoff">交接包（handoff）</option>
                              <option value="summary">摘要（summary）</option>
                              <option value="section">指定章节（section）</option>
                              <option value="full">全文（full）</option>
                            </Select>
                          </Field>
                        </div>

                        <Input
                          className="zf-mono"
                          disabled={readOnly}
                          value={item.from}
                          placeholder="node_id.artifact_name"
                          onChange={(e) => {
                            const val = e.target.value;
                            onMutateNode((t) => {
                              const list = [...(t.consumes ?? [])];
                              if (list[idx]) list[idx] = { ...list[idx], from: val };
                              t.consumes = list;
                            });
                          }}
                        />

                        {item.inject === "section" && (
                          <Field label="章节名称（section）">
                            <Input
                              disabled={readOnly}
                              value={item.section ?? ""}
                              placeholder="例如：接口设计 / 验收标准"
                              onChange={(e) => {
                                const val = e.target.value;
                                onMutateNode((t) => {
                                  const list = [...(t.consumes ?? [])];
                                  if (!list[idx]) return;
                                  const next: StudioConsumeSpec = { ...list[idx] };
                                  if (val.trim()) next.section = val;
                                  else delete next.section;
                                  list[idx] = next;
                                  t.consumes = list;
                                });
                              }}
                            />
                          </Field>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </StudioSection>
          )}

          {/* 策略页签 2d：晚绑定验证门禁（verify，v7.0） */}
          {!isWorkflow && (
            <StudioSection
              title="验证门禁（verify）"
              badge={<span className="zf-subtab-count zf-tabular">{node.verify?.length ?? 0}</span>}
              defaultOpen={Boolean(node.verify?.length)}
              action={
                !readOnly ? (
                  <Button
                    variant="ghost"
                    size="xs"
                    onClick={() =>
                      onMutateNode((t) => {
                        const list = [...(t.verify ?? [])];
                        let n = list.length + 1;
                        while (list.some((v) => v.id === `verify-${n}`)) n += 1;
                        list.push({
                          id: `verify-${n}`,
                          kind: "artifact_schema",
                          artifact: artifacts[0]?.name ?? "",
                          required: true,
                        });
                        t.verify = list;
                      })
                    }
                  >
                    <Plus size={14} strokeWidth={1.6} /> 添加
                  </Button>
                ) : undefined
              }
            >
              {(node.verify?.length ?? 0) === 0 ? (
                <div className="zf-studio-empty-hint">未绑定验证门禁（默认可空，仅记录被动证据）</div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {(node.verify ?? []).map((ver, idx) => {
                    const updateVerifier = (patch: (cur: StudioVerifierSpec) => StudioVerifierSpec) => {
                      onMutateNode((t) => {
                        const list = [...(t.verify ?? [])];
                        if (!list[idx]) return;
                        list[idx] = patch({ ...list[idx] });
                        t.verify = list;
                      });
                    };
                    const artifactName = typeof ver.artifact === "string" ? ver.artifact : "";
                    const splitLinesOrComma = (raw: string) =>
                      raw
                        .split(/[\r\n,]+/)
                        .map((s) => s.trim())
                        .filter(Boolean);

                    return (
                      <div
                        key={idx}
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                          padding: 8,
                          border: "1px solid var(--zf-border-subtle)",
                          borderRadius: "var(--zf-radius-md)",
                          background: "var(--zf-bg-surface)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                          <Input
                            className="zf-mono"
                            disabled={readOnly}
                            value={ver.id}
                            aria-label={`门禁 ID ${idx + 1}`}
                            placeholder="verify-id"
                            onChange={(e) => updateVerifier((cur) => ({ ...cur, id: e.target.value }))}
                          />
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                            <Switch
                              checked={ver.required !== false}
                              disabled={readOnly}
                              ariaLabel={`门禁 ${ver.id} 是否必填`}
                              onChange={(req) => updateVerifier((cur) => ({ ...cur, required: req }))}
                            />
                            <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-secondary)" }}>
                              必填
                            </span>
                            {!readOnly && (
                              <button
                                type="button"
                                className="zf-compact-item-del"
                                title="删除验证门禁"
                                aria-label="删除验证门禁"
                                onClick={() =>
                                  onMutateNode((t) => {
                                    const list = (t.verify ?? []).filter((_, i) => i !== idx);
                                    if (list.length > 0) t.verify = list;
                                    else delete t.verify;
                                  })
                                }
                              >
                                <Trash2 size={14} strokeWidth={1.6} />
                              </button>
                            )}
                          </div>
                        </div>

                        <Field label="校验类型">
                          <Select
                            aria-label={`校验类型 ${idx + 1}`}
                            value={ver.kind}
                            disabled={readOnly}
                            onChange={(e) => {
                              const nextKind = e.target.value;
                              updateVerifier((cur) => {
                                const base: StudioVerifierSpec = {
                                  id: cur.id,
                                  name: cur.name,
                                  kind: nextKind,
                                  required: cur.required !== false,
                                };
                                if (nextKind === "artifact_schema" || nextKind === "non_empty") {
                                  base.artifact = artifacts[0]?.name ?? "";
                                } else if (nextKind === "slot") {
                                  base.slot = "test";
                                  base.required_if_missing = false;
                                } else if (nextKind === "command") {
                                  base.command = "";
                                } else if (nextKind === "plugin_checker") {
                                  base.plugin = "zf.checker.builtin";
                                } else if (nextKind === "path_scope") {
                                  base.allowed_paths = [];
                                }
                                return base;
                              });
                            }}
                          >
                            <option value="artifact_schema">结构校验（artifact_schema）</option>
                            <option value="slot">项目槽位（slot）</option>
                            <option value="non_empty">非空校验（non_empty）</option>
                            <option value="path_scope">写入范围（path_scope）</option>
                            <option value="command">命令执行（command）</option>
                            <option value="plugin_checker">插件检查器（plugin_checker）</option>
                          </Select>
                        </Field>

                        {ver.kind === "artifact_schema" && (
                          <>
                            <Field label="目标交付件短名">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={artifactName}
                                placeholder={artifacts[0]?.name || "spec"}
                                onChange={(e) => updateVerifier((cur) => ({ ...cur, artifact: e.target.value }))}
                              />
                            </Field>
                            <Field label="必填标题" hint="换行或逗号分隔">
                              <Textarea
                                rows={2}
                                disabled={readOnly}
                                value={(Array.isArray(ver.required_headings) ? ver.required_headings : []).join("\n")}
                                placeholder={"背景\n方案\n验收标准"}
                                onChange={(e) => {
                                  const list = splitLinesOrComma(e.target.value);
                                  updateVerifier((cur) => {
                                    const next = { ...cur };
                                    if (list.length > 0) next.required_headings = list;
                                    else delete next.required_headings;
                                    return next;
                                  });
                                }}
                              />
                            </Field>
                            <Field label="必填字段 / 列名" hint="JSON/YAML/CSV 适用">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={(Array.isArray(ver.required_fields) ? ver.required_fields : []).join(", ")}
                                placeholder="summary, items, conclusion"
                                onChange={(e) => {
                                  const list = splitLinesOrComma(e.target.value);
                                  updateVerifier((cur) => {
                                    const next = { ...cur };
                                    if (list.length > 0) next.required_fields = list;
                                    else delete next.required_fields;
                                    return next;
                                  });
                                }}
                              />
                            </Field>
                          </>
                        )}

                        {ver.kind === "slot" && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            <Field label="项目验证槽位名" hint="对应 .zeroflow/project.yaml">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={typeof ver.slot === "string" ? ver.slot : ""}
                                placeholder="test / lint / typecheck"
                                onChange={(e) => updateVerifier((cur) => ({ ...cur, slot: e.target.value }))}
                              />
                            </Field>
                            <SwitchRow
                              label="槽位缺失时判定失败"
                              checked={Boolean(ver.required_if_missing)}
                              disabled={readOnly}
                              onChange={(val) =>
                                updateVerifier((cur) => ({ ...cur, required_if_missing: val }))
                              }
                            />
                          </div>
                        )}

                        {ver.kind === "non_empty" && (
                          <div className="zf-form-grid-2">
                            <Field label="目标交付件短名">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={artifactName}
                                placeholder={artifacts[0]?.name || "spec"}
                                onChange={(e) => updateVerifier((cur) => ({ ...cur, artifact: e.target.value }))}
                              />
                            </Field>
                            <Field label="最小字节数">
                              <Input
                                type="number"
                                className="zf-mono"
                                min={1}
                                disabled={readOnly}
                                value={typeof ver.min_bytes === "number" ? String(ver.min_bytes) : ""}
                                placeholder="1"
                                onChange={(e) => {
                                  const raw = e.target.value.trim();
                                  const num = Number.parseInt(raw, 10);
                                  updateVerifier((cur) => {
                                    const next = { ...cur };
                                    if (!raw || Number.isNaN(num)) delete next.min_bytes;
                                    else next.min_bytes = Math.max(1, num);
                                    return next;
                                  });
                                }}
                              />
                            </Field>
                          </div>
                        )}

                        {ver.kind === "path_scope" && (
                          <Field label="允许写入路径前缀" hint="留空则复用能力锁 write_paths">
                            <Textarea
                              rows={2}
                              className="zf-mono"
                              disabled={readOnly}
                              value={(Array.isArray(ver.allowed_paths) ? ver.allowed_paths : []).join("\n")}
                              placeholder={"src/\ntests/"}
                              onChange={(e) => {
                                const list = splitLinesOrComma(e.target.value);
                                updateVerifier((cur) => ({ ...cur, allowed_paths: list }));
                              }}
                            />
                          </Field>
                        )}

                        {ver.kind === "command" && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            <Field label="校验命令">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={typeof ver.command === "string" ? ver.command : ""}
                                placeholder="cargo test --offline"
                                onChange={(e) => updateVerifier((cur) => ({ ...cur, command: e.target.value }))}
                              />
                            </Field>
                            <Field label="超时（秒）">
                              <Input
                                type="number"
                                className="zf-mono"
                                min={1}
                                max={600}
                                disabled={readOnly}
                                value={typeof ver.timeout_secs === "number" ? String(ver.timeout_secs) : ""}
                                placeholder="120"
                                onChange={(e) => {
                                  const raw = e.target.value.trim();
                                  const num = Number.parseInt(raw, 10);
                                  updateVerifier((cur) => {
                                    const next = { ...cur };
                                    if (!raw || Number.isNaN(num)) delete next.timeout_secs;
                                    else next.timeout_secs = Math.max(1, Math.min(600, num));
                                    return next;
                                  });
                                }}
                              />
                            </Field>
                          </div>
                        )}

                        {ver.kind === "plugin_checker" && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            <Field label="Checker 插件名" hint="填 * 调用全部已装载检查器">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={typeof ver.plugin === "string" ? ver.plugin : ""}
                                placeholder="zf.checker.builtin"
                                onChange={(e) => updateVerifier((cur) => ({ ...cur, plugin: e.target.value }))}
                              />
                            </Field>
                            <div className="zf-form-grid-2">
                              <Field label="指定交付件">
                                <Input
                                  className="zf-mono"
                                  disabled={readOnly}
                                  value={artifactName}
                                  placeholder="留空校验全部"
                                  onChange={(e) => {
                                    const val = e.target.value.trim();
                                    updateVerifier((cur) => {
                                      const next = { ...cur };
                                      if (val) next.artifact = val;
                                      else delete next.artifact;
                                      return next;
                                    });
                                  }}
                                />
                              </Field>
                              <Field label="规则名（可选）">
                                <Input
                                  className="zf-mono"
                                  disabled={readOnly}
                                  value={typeof ver.rule === "string" ? ver.rule : ""}
                                  placeholder="如 no_secret"
                                  onChange={(e) => {
                                    const val = e.target.value.trim();
                                    updateVerifier((cur) => {
                                      const next = { ...cur };
                                      if (val) next.rule = val;
                                      else delete next.rule;
                                      return next;
                                    });
                                  }}
                                />
                              </Field>
                            </div>
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </StudioSection>
          )}

          {/* 策略页签 3：失败返工 */}
          <StudioSection
            title="失败返工"
            collapsible={false}
            action={
              <Switch
                checked={onFailureEnabled}
                disabled={readOnly}
                ariaLabel="启用失败返工"
                onChange={(enabled) => {
                  onMutateNode((t) => {
                    if (enabled) t.on_failure = { max_reworks: 3 };
                    else delete t.on_failure;
                  });
                }}
              />
            }
          >
            {onFailureEnabled && node.on_failure ? (
              <>
                <div className="zf-form-grid-2">
                  <Field label="返工目标">
                    <Select
                      value={node.on_failure.rework_to ?? ""}
                      disabled={readOnly}
                      onChange={(e) => {
                        const val = e.target.value;
                        onMutateNode((t) => {
                          t.on_failure = t.on_failure ?? { max_reworks: 3 };
                          t.on_failure.rework_to = val || undefined;
                        });
                      }}
                    >
                      <option value="">不指定</option>
                      {siblingWorkNodes.map((n) => (
                        <option key={n.id} value={n.id}>
                          {n.name} · {n.id}
                        </option>
                      ))}
                    </Select>
                  </Field>

                  <Field label="最大次数">
                    <Input
                      type="number"
                      className="zf-mono"
                      min={0}
                      disabled={readOnly}
                      value={String(node.on_failure.max_reworks ?? 3)}
                      onChange={(e) => {
                        const num = Number.parseInt(e.target.value, 10);
                        onMutateNode((t) => {
                          t.on_failure = t.on_failure ?? {};
                          t.on_failure.max_reworks = Number.isNaN(num) ? 3 : Math.max(0, num);
                        });
                      }}
                    />
                  </Field>
                </div>

                <Field label="返工粒度">
                  <SegmentedControl<"default" | "targeted_subtasks" | "full_retry">
                    fullWidth
                    value={failureStrategyValue}
                    onChange={(next) => {
                      if (readOnly) return;
                      onMutateNode((t) => {
                        t.on_failure = t.on_failure ?? { max_reworks: 3 };
                        t.on_failure.strategy = next === "default" ? undefined : next;
                      });
                    }}
                    options={[
                      { value: "default", label: "默认" },
                      { value: "targeted_subtasks", label: "按子任务" },
                      { value: "full_retry", label: "整节点" },
                    ]}
                  />
                </Field>

                <Field label="升级模型（escalation_model）" hint="可选：连续返工超限后切换的更强模型 ID">
                  <Input
                    className="zf-mono"
                    disabled={readOnly}
                    value={node.on_failure.escalation_model ?? ""}
                    placeholder="留空则保持当前模型"
                    onChange={(e) => {
                      const val = e.target.value.trim();
                      onMutateNode((t) => {
                        t.on_failure = t.on_failure ?? { max_reworks: 3 };
                        t.on_failure.escalation_model = val || undefined;
                      });
                    }}
                  />
                </Field>
              </>
            ) : (
              <div className="zf-studio-empty-hint">未启用自动返工</div>
            )}
          </StudioSection>

          {/* 策略页签 4：出口端口 */}
          <StudioSection
            title="出口端口"
            badge={<span className="zf-subtab-count">{outputs.length}</span>}
            action={
              !readOnly ? (
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() =>
                    onMutateNode((t) => {
                      const list =
                        t.outputs && t.outputs.length > 0
                          ? [...t.outputs]
                          : defaultOutputsForKind(kind);
                      const idx = list.length + 1;
                      const pid = list.some((p) => p.id === "error") ? `branch-${idx}` : "error";
                      list.push({
                        id: pid,
                        kind: pid === "error" ? "error" : "branch",
                        label: pid === "error" ? "异常" : `分支 ${idx}`,
                      });
                      t.outputs = list;
                    })
                  }
                >
                  <Plus size={14} strokeWidth={1.6} /> 添加
                </Button>
              ) : undefined
            }
            defaultOpen={outputs.length > 1}
          >
            <div className="zf-studio-ports-editor">
              <div className="zf-studio-port-head">
                <span>ID</span>
                <span>类型</span>
                <span>标签</span>
                <span />
              </div>
              {outputs.map((port, idx, arr) => (
                <div key={idx} className="zf-studio-port-editor-row">
                  <Input
                    className="zf-mono"
                    value={port.id}
                    disabled={readOnly}
                    placeholder="id"
                    aria-label="出口 ID"
                    onChange={(e) => {
                      const nextId = e.target.value.trim() || port.id;
                      const prevId = port.id;
                      onMutateNode((t, curEdges) => {
                        const list = t.outputs ? [...t.outputs] : defaultOutputsForKind(kind);
                        if (list[idx]) list[idx].id = nextId;
                        t.outputs = list;
                        if (prevId !== nextId) {
                          return curEdges.map((edge) =>
                            edge.source === t.id && (edge.source_output || "next") === prevId
                              ? { ...edge, source_output: nextId }
                              : edge
                          );
                        }
                      });
                    }}
                  />
                  <Select
                    value={port.kind}
                    disabled={readOnly}
                    aria-label="出口类型"
                    onChange={(e) => {
                      const val = e.target.value as OutputKind;
                      onMutateNode((t) => {
                        const list = t.outputs ? [...t.outputs] : defaultOutputsForKind(kind);
                        if (list[idx]) list[idx].kind = val;
                        t.outputs = list;
                      });
                    }}
                  >
                    <option value="next">next</option>
                    <option value="error">error</option>
                    <option value="end">end</option>
                    <option value="branch">branch</option>
                  </Select>
                  <Input
                    value={port.label}
                    disabled={readOnly}
                    placeholder="标签"
                    aria-label="出口标签"
                    onChange={(e) => {
                      const val = e.target.value;
                      onMutateNode((t) => {
                        const list = t.outputs ? [...t.outputs] : defaultOutputsForKind(kind);
                        if (list[idx]) list[idx].label = val;
                        t.outputs = list;
                      });
                    }}
                  />
                  {arr.length > 1 && !readOnly ? (
                    <button
                      type="button"
                      className="zf-compact-item-del"
                      aria-label="删除出口"
                      onClick={() =>
                        onMutateNode((t, curEdges) => {
                          const removedId = port.id;
                          t.outputs = (t.outputs ?? defaultOutputsForKind(kind)).filter(
                            (_, i) => i !== idx
                          );
                          return curEdges.filter(
                            (edge) =>
                              !(
                                edge.source === t.id &&
                                (edge.source_output || "next") === removedId
                              )
                          );
                        })
                      }
                    >
                      <Trash2 size={14} strokeWidth={1.6} />
                    </button>
                  ) : (
                    <span />
                  )}
                </div>
              ))}
            </div>
          </StudioSection>

          {/* 策略页签 5：节点元信息（默认折叠） */}
          <StudioSection title="节点元信息" defaultOpen={false}>
            <div className="zf-form-grid-2">
              <Field
                label="节点 ID"
                hint={
                  !idValid
                    ? idDuplicate
                      ? "ID 重复"
                      : "小写字母开头"
                    : idChanged
                    ? "回车生效"
                    : undefined
                }
              >
                <Input
                  className="zf-mono"
                  value={idDraft}
                  disabled={readOnly}
                  onChange={(e) => setIdDraftState({ forId: node.id, value: e.target.value })}
                  onBlur={commitNodeId}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") e.currentTarget.blur();
                  }}
                />
              </Field>

              <Field label="目录序号">
                <Input
                  type="number"
                  className="zf-mono"
                  disabled={readOnly}
                  value={String(node.order ?? 1)}
                  onChange={(e) => {
                    const num = Number.parseInt(e.target.value, 10);
                    onMutateNode((t) => {
                      t.order = Number.isNaN(num) ? 0 : Math.max(0, num);
                    });
                  }}
                />
              </Field>
            </div>

            <Field label="节点类型">
              <Select
                value={kind}
                disabled={readOnly}
                onChange={(e) => {
                  const nextKind = e.target.value as "task" | "workflow";
                  if (nextKind === kind) return;
                  onMutateNode((t) => {
                    t.kind = nextKind;
                    if (nextKind === "workflow") {
                      delete t.agent;
                      t.workflow = t.workflow ?? createDefaultSubWorkflow(t.order || 1);
                      if (!t.workflow.orchestrator) {
                        t.workflow.orchestrator = { agent: DEFAULT_ORCHESTRATOR_AGENT };
                      }
                    } else {
                      delete t.workflow;
                      t.agent = t.agent || DEFAULT_WORKER_AGENT;
                    }
                  });
                }}
              >
                <option value="task">普通任务</option>
                <option value="workflow">嵌套子工作流</option>
              </Select>
            </Field>

            {!readOnly && (
              <div className="zf-studio-danger-bar">
                <Button variant="danger" size="sm" onClick={() => onDeleteNode(node.id)}>
                  <Trash2 size={14} strokeWidth={1.6} /> 删除节点
                </Button>
              </div>
            )}
          </StudioSection>
        </>
      )}
    </div>
  );
}
