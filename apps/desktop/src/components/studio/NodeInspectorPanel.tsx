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
import { isImeKeyEvent } from "../../utils/ime";
import {
  LOCAL_HOST_ID,
  type AgentProfile,
  type IndexedUiSlot,
  type RuntimeView,
  type SharedSkill,
} from "../../types";
import { AssetPickerList, type AssetPickerItem } from "../config/AssetPickerList";
import { EffectiveConfigWaterfall } from "../config/EffectiveConfigWaterfall";
import { PluginSlotHost } from "../plugins";
import {
  Badge,
  Button,
  Checkbox,
  DropdownMenu,
  Field,
  FollowRuntimeLabel,
  Input,
  ModelBrandLabel,
  RuntimeBrandLabel,
  Select,
  Switch,
  SwitchRow,
  Tabs,
  Textarea,
} from "../ui";
import { formatReasoningEffortLabel } from "../../utils/runtimeDisplay";
import { NodeContractTab } from "./NodeContractTab";
import { NodeFlowTab } from "./NodeFlowTab";
import {
  createDefaultSubWorkflow,
  DEFAULT_ORCHESTRATOR_AGENT,
  defaultOutputsForKind,
  inferNodeKind,
  isReadonlyPluginAgent,
  isValidSafeRelPath,
  isValidSlug,
  resolveAgentProfile,
  type ArtifactRefOption,
  type ArtifactType,
  type OrchestrationMode,
  type StudioEdgeData,
  type StudioNodeData,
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

type NodeTab = "basic" | "flow" | "contract" | "plugin";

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

  // 扩展插槽卸载归零或切到子工作流节点时自动回退至基础页签（严格位于提前 return 之前）
  useEffect(() => {
    if (activeTab === "plugin" && pluginInspectorSlots.length === 0) {
      setActiveTab("basic");
    } else if (activeTab === "contract" && isWorkflow) {
      setActiveTab("basic");
    }
  }, [activeTab, pluginInspectorSlots.length, isWorkflow]);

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
  const upstreamArtifactRefs = allArtifactRefs.filter((r) => r.nodeId !== node.id);

  const reviewGateEnabled = Boolean(effectiveReviewGate);
  const reviewArtifacts = effectiveReviewGate?.artifacts ?? [];
  const onFailureEnabled = Boolean(node.on_failure);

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

  const flowBadgeCount =
    (node.dynamic ? 1 : 0) +
    (node.when?.trim() ? 1 : 0) +
    (node.worktree && node.worktree !== "inherit" ? 1 : 0) +
    (node.join_policy && node.join_policy !== "all_success" ? 1 : 0) +
    (onFailureEnabled ? 1 : 0) +
    (outputs.length > 1 ? 1 : 0);

  const contractBadgeCount =
    (node.gate === "orchestrator" ? 1 : 0) +
    (node.capabilities ? 1 : 0) +
    (node.role_contract ? 1 : 0) +
    (node.consumes?.length ?? 0) +
    (node.verify?.length ?? 0);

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

  const tabItems = [
    { value: "basic" as const, label: "常规" },
    {
      value: "flow" as const,
      label: "流转",
      count: flowBadgeCount > 0 ? flowBadgeCount : undefined,
    },
    ...(!isWorkflow
      ? [
          {
            value: "contract" as const,
            label: "契约",
            count: contractBadgeCount > 0 ? contractBadgeCount : undefined,
          },
        ]
      : []),
    ...(pluginInspectorSlots.length > 0
      ? [
          {
            value: "plugin" as const,
            label: "扩展",
            count: pluginInspectorSlots.length,
          },
        ]
      : []),
  ];

  return (
    <div className="zf-studio-inspector-stack zf-inspector">
      {/* 精简身份头 */}
      <div className="zf-studio-inspector-head">
        <div className="zf-studio-inspector-head-left">
          <Badge variant={isWorkflow ? "info" : "neutral"}>
            {isWorkflow ? "子流程" : "任务"}
          </Badge>
          {node.dynamic && <Badge variant="dynamic">裂化</Badge>}
          <code className="zf-mono zf-studio-id-chip" title={node.id}>
            {node.id}
          </code>
        </div>
        <div className="zf-studio-inspector-head-right">
          {isWorkflow && (
            <Button variant="ghost" size="xs" onClick={() => onEnterSubworkflow(node.id)}>
              <Maximize2 size={13} strokeWidth={1.5} /> 进入子流
            </Button>
          )}
          {!readOnly && (
            <DropdownMenu
              align="end"
              ariaLabel="节点操作菜单"
              minWidth={136}
              trigger={({ ref, toggle, ariaProps }) => (
                <Button
                  ref={ref}
                  variant="ghost"
                  size="icon"
                  aria-label="更多操作"
                  onClick={toggle}
                  {...ariaProps}
                >
                  <MoreHorizontal size={14} strokeWidth={1.5} />
                </Button>
              )}
              items={[
                {
                  id: "delete",
                  label: "删除节点",
                  icon: <Trash2 size={14} strokeWidth={1.5} />,
                  danger: true,
                  onSelect: () => onDeleteNode(node.id),
                },
              ]}
            />
          )}
        </div>
      </div>

      {/* 清晰的 3 分区页签：常规 | 流转 | 契约（+ 扩展） */}
      <div className="zf-inspector-tabs">
        <Tabs<NodeTab>
          value={activeTab}
          onChange={setActiveTab}
          ariaLabel="节点属性分类"
          items={tabItems}
        />
      </div>

      {activeTab === "basic" ? (
        <>
          {/* 1. 基本信息 */}
          <StudioSection title="基本信息" collapsible={false}>
            <Field label="名称">
              <Input
                value={node.name}
                disabled={readOnly}
                placeholder="需求澄清"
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
                        <Braces size={12} strokeWidth={1.5} />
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
                placeholder="专属执行指令（可选）"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.prompt_brief = val.trim() ? val : undefined;
                  });
                }}
              />
            </Field>
          </StudioSection>

          {/* 2. 执行角色与模型覆写 */}
          <StudioSection
            title="执行角色"
            collapsible={false}
            action={
              onEditAgent ? (
                <div className="zf-inspector-inline-actions">
                  {resolvedAgent && (
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => onEditAgent(resolvedAgent, "edit")}
                    >
                      <Pencil size={13} strokeWidth={1.5} />
                      {isReadonlyPluginAgent(resolvedAgent) ? "查看" : "编辑"}
                    </Button>
                  )}
                  {!readOnly && (
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() =>
                        onEditAgent(resolvedAgent ?? null, resolvedAgent ? "clone" : "create")
                      }
                    >
                      {resolvedAgent ? (
                        <Copy size={13} strokeWidth={1.5} />
                      ) : (
                        <Plus size={13} strokeWidth={1.5} />
                      )}
                      {resolvedAgent ? "派生" : "新建"}
                    </Button>
                  )}
                </div>
              ) : undefined
            }
          >
            {isWorkflow && (
              <Field label="调度模式">
                <Select
                  aria-label="子工作流调度模式"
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
                  <option value="">继承顶层</option>
                  <option value="supervised">波次监督</option>
                  <option value="deterministic">确定性直推</option>
                  <option value="autonomous">全自主编排</option>
                </Select>
              </Field>
            )}

            <Field label={isWorkflow ? "编排 Agent" : "Agent"}>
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

            {/* 节点级模型与技能覆写（默认折叠，静谧浅灰凹槽） */}
            <div className="zf-override-group">
              <div className="zf-override-group-head">
                <button
                  type="button"
                  className="zf-override-group-toggle"
                  aria-expanded={showOverridePanel}
                  onClick={() => setShowOverridePanel((prev) => !prev)}
                >
                  {showOverridePanel ? (
                    <ChevronDown size={14} strokeWidth={1.5} />
                  ) : (
                    <ChevronRight size={14} strokeWidth={1.5} />
                  )}
                  <span>模型与技能覆写</span>
                  {hasNodeOverrides && <span className="zf-override-dot" title="已覆写" />}
                </button>
                {hasNodeOverrides && !readOnly ? (
                  <button
                    type="button"
                    className="zf-override-reset-btn"
                    onClick={resetAllOverrides}
                  >
                    <RotateCcw size={12} strokeWidth={1.5} /> 还原
                  </button>
                ) : (
                  <span className="zf-override-group-status">
                    {hasNodeOverrides ? "已覆写" : "跟随会话"}
                  </span>
                )}
              </div>

              {showOverridePanel && (
                <div
                  className={`zf-inspector-well ${hasNodeOverrides ? "is-overridden" : ""}`.trim()}
                >
                  <div className="zf-form-grid-2">
                    <Field label="运行时">
                      <Select
                        value={nodeOverrideRuntime}
                        disabled={readOnly}
                        onValueChange={(val) => {
                          onMutateNode((t) => {
                            t.runtime = val || undefined;
                            if (!val) {
                              delete t.model;
                              delete t.reasoning_effort;
                            }
                          });
                        }}
                        options={[
                          {
                            value: "",
                            label: <FollowRuntimeLabel label="跟随会话" size={13} />,
                            textLabel: "跟随会话",
                          },
                          ...runtimeConfigs
                            .filter((r) => r.enabled || r.runtime_id === nodeOverrideRuntime)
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
                        value={nodeOverrideModel}
                        disabled={readOnly}
                        onValueChange={(val) => {
                          onMutateNode((t) => {
                            t.model = val || undefined;
                            if (!val) delete t.reasoning_effort;
                          });
                        }}
                        options={[
                          {
                            value: "",
                            label: <FollowRuntimeLabel label="跟随会话" size={13} />,
                            textLabel: "跟随会话",
                          },
                          ...(nodeOverrideModel &&
                          !scannedModels.some((m) => m.id === nodeOverrideModel)
                            ? [
                                {
                                  value: nodeOverrideModel,
                                  label: (
                                    <ModelBrandLabel
                                      modelId={nodeOverrideModel}
                                      label={nodeOverrideModel}
                                      size={14}
                                      mono
                                    />
                                  ),
                                  textLabel: nodeOverrideModel,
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
                            {formatReasoningEffortLabel(lv)}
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
              runtimeConfigs={runtimeConfigs}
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

          {/* 3. 交付产物 */}
          <StudioSection
            title="交付产物"
            badge={
              artifacts.length > 0 ? (
                <span className="zf-subtab-count zf-tabular">{artifacts.length}</span>
              ) : undefined
            }
            action={
              !readOnly ? (
                <Button variant="ghost" size="xs" onClick={handleAddArtifact}>
                  <Plus size={14} strokeWidth={1.5} /> 添加
                </Button>
              ) : undefined
            }
            defaultOpen={artifacts.length > 0}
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
                            <ChevronDown size={14} strokeWidth={1.5} />
                          ) : (
                            <ChevronRight size={14} strokeWidth={1.5} />
                          )}
                          <span className="zf-compact-item-name">
                            {art.name || "未命名"}
                          </span>
                          <span className="zf-compact-item-meta zf-mono">{art.path}</span>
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
                            <Trash2 size={14} strokeWidth={1.5} />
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
                                placeholder="templates/prd.md"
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
                              placeholder="用途说明（可选）"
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
          </StudioSection>

          {/* 4. 人工评审门禁（头部带开关，关闭时不占版面） */}
          <section className="zf-inspector-toggle-block">
            <div className="zf-inspector-toggle-head">
              <span className="zf-inspector-toggle-title">
                <span>人工评审</span>
                {!reviewGateEnabled && <span className="zf-inspector-toggle-sub">完成后审批产物</span>}
              </span>
              <Switch
                checked={reviewGateEnabled}
                disabled={readOnly}
                ariaLabel="启用人工评审"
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
            </div>

            {reviewGateEnabled && effectiveReviewGate && (
              <div className="zf-inspector-well">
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

                <Field label="检查清单" hint="每行一条">
                  <Textarea
                    rows={2}
                    value={checklistDraft}
                    disabled={readOnly}
                    placeholder="可选检查项"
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
                          if (isImeKeyEvent(e)) return;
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
          </section>
        </>
      ) : activeTab === "flow" ? (
        <NodeFlowTab
          node={node}
          scopeNodes={scopeNodes}
          scopeEdges={scopeEdges}
          upstreamArtifactRefs={upstreamArtifactRefs}
          agentPickerItems={agentPickerItems}
          readOnly={readOnly}
          idDraft={idDraft}
          idValid={idValid}
          idDuplicate={idDuplicate}
          idChanged={idChanged}
          onChangeIdDraft={(val) => setIdDraftState({ forId: node.id, value: val })}
          onCommitNodeId={commitNodeId}
          onMutateNode={onMutateNode}
          onDeleteNode={onDeleteNode}
        />
      ) : activeTab === "contract" ? (
        <NodeContractTab
          node={node}
          upstreamArtifactRefs={upstreamArtifactRefs}
          readOnly={readOnly}
          onMutateNode={onMutateNode}
        />
      ) : (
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
      )}
    </div>
  );
}
