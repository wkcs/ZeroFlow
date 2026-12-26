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
  RotateCcw,
  Trash2,
} from "lucide-react";
import type { AgentProfile, OutputKind, RuntimeView, SharedSkill } from "../../types";
import { AssetPickerList, type AssetPickerItem } from "../config/AssetPickerList";
import { EffectiveConfigWaterfall } from "../config/EffectiveConfigWaterfall";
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
  type JoinPolicy,
  type StudioEdgeData,
  type StudioNodeData,
  type WorktreeMode,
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

type NodeTab = "basic" | "policy";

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
  const effectiveReviewGate = node.review_gate ?? node.human_review;
  const nodeCriteriaJoined = (node.acceptance_criteria ?? []).join("\n");
  const reviewChecklistJoined = (effectiveReviewGate?.checklist ?? []).join("\n");
  const [criteriaDraft, setCriteriaDraft] = useState(nodeCriteriaJoined);
  const [checklistDraft, setChecklistDraft] = useState(reviewChecklistJoined);

  useEffect(() => {
    setCriteriaDraft(nodeCriteriaJoined);
  }, [node.id, nodeCriteriaJoined]);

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
    (outputs.length > 1 ? 1 : 0);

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

      {/* 双子页签：基础 | 策略（始终可切换，不受只读态锁死） */}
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

            <Field label="节点目标">
              <Textarea
                rows={2}
                value={node.goal ?? ""}
                disabled={readOnly}
                placeholder="明确本节点要达成的目标与预期结果"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.goal = val.trim() ? val : undefined;
                  });
                }}
              />
            </Field>

            <Field label="验收标准">
              <Textarea
                rows={2}
                value={criteriaDraft}
                disabled={readOnly}
                placeholder="每行一条验收标准（可选）"
                onChange={(e) => {
                  const val = e.target.value;
                  setCriteriaDraft(val);
                  const lines = val.split("\n").map((s) => s.trim()).filter(Boolean);
                  onMutateNode((t) => {
                    t.acceptance_criteria = lines.length > 0 ? lines : undefined;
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
                {!isWorkflow && <option value="">跟随默认执行角色</option>}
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
                    {hasNodeOverrides ? "已覆写" : "继承默认"}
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
                        <option value="">继承默认</option>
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
                        <option value="">继承默认</option>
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
                        <option value="">继承默认</option>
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
                                          nextType === "markdown"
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
                    <option value="inherit">继承默认</option>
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
                    <option value="inherit">继承默认</option>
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
