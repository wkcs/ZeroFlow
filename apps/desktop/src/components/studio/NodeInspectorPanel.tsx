import { useEffect, useState } from "react";
import {
  AlertTriangle,
  Bot,
  Check,
  Copy,
  FileText,
  FolderTree,
  GitBranch,
  Layers,
  Maximize2,
  Pencil,
  Plus,
  RotateCcw,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import type { AgentProfile, OutputKind, RuntimeView, SharedSkill } from "../../types";
import { EffectiveConfigWaterfall } from "../config/EffectiveConfigWaterfall";
import { Badge, Button, Field, Input, Select, Textarea } from "../ui";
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

const FAILURE_STRATEGY_PRESETS = ["targeted_subtasks", "full_retry"];
const DYNAMIC_TEMPLATE_VARS = [
  { token: "{{task.id}}", label: "子任务ID" },
  { token: "{{task.title}}", label: "子任务标题" },
  { token: "{{task.inputs.scope}}", label: "作用域" },
  { token: "{{task.inputs.acceptance}}", label: "验收标准" },
];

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

  const [idDraftState, setIdDraftState] = useState({ forId: node.id, value: node.id });
  const [customReviewArt, setCustomReviewArt] = useState("");
  const [showOverridePanel, setShowOverridePanel] = useState(false);

  useEffect(() => {
    setIdDraftState({ forId: node.id, value: node.id });
    setCustomReviewArt("");
    setShowOverridePanel(
      Boolean(
        node.runtime ||
          node.model ||
          node.reasoning_effort ||
          (node.skills && node.skills.length > 0)
      )
    );
  }, [node.id]);

  const idDraft = idDraftState.forId === node.id ? idDraftState.value : node.id;
  const trimmedId = idDraft.trim();
  const idChanged = idDraftState.forId === node.id && trimmedId !== node.id;
  const idDuplicate =
    idChanged && scopeNodes.some((n) => n.id === trimmedId && n.id !== node.id);
  const idValid = isValidSlug(trimmedId) && !idDuplicate;

  const commitNodeId = () => {
    if (idDraftState.forId !== node.id || !idChanged) return;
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
      <div className="zf-studio-inspector-stack">
        <div className="zf-studio-inspector-head">
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
            <Badge variant={kind === "start" ? "info" : "ok"}>
              {kind === "start" ? "开始节点" : "结束节点"}
            </Badge>
            <code className="zf-mono zf-studio-id-chip">{node.id}</code>
          </div>
          <span className="zf-studio-head-sub">
            {kind === "start" ? "流程入口" : "流程出口"}
          </span>
        </div>

        <StudioSection title="控制节点设置" icon={<SlidersHorizontal size={12} />} defaultOpen>
          <Field label="节点名称">
            <Input
              value={node.name}
              onChange={(e) => {
                const val = e.target.value;
                onMutateNode((t) => {
                  t.name = val;
                });
              }}
            />
          </Field>
          {kind === "start" && primaryPort && (
            <Field label="入口连线标签">
              <Input
                value={primaryPort.label}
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
              ? "开始节点由确定性引擎自动初始化并派发首个就绪节点，不可删除。"
              : "结束节点由顶层编排 Agent 负责交付验收与归档收口，不可删除。"}
          </div>
        </StudioSection>
      </div>
    );
  }

  const rawBoundAgent = isWorkflow
    ? node.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
    : node.agent ?? "";
  const resolvedAgent = resolveAgentProfile(agents, rawBoundAgent);
  const selectAgentValue =
    agents.some((a) => a.id === rawBoundAgent)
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

  const reviewGateEnabled = Boolean(node.review_gate);
  const reviewArtifacts = node.review_gate?.artifacts ?? [];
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
    nodeOverrideRuntime || resolvedAgent?.runtime_id || runtimeConfigs.find((r) => r.enabled)?.runtime_id || "";
  const effectiveRtObj =
    runtimeConfigs.find((r) => r.runtime_id === effectiveRuntimeId) ?? null;
  const scannedModels = effectiveRtObj?.scan?.models ?? [];
  const selectedModelObj =
    scannedModels.find((m) => m.id === (nodeOverrideModel || resolvedAgent?.model_id || effectiveRtObj?.default_model)) ??
    null;
  const supportedEfforts = selectedModelObj?.supported_reasoning_efforts ?? [];

  const toggleReviewArtifact = (name: string) => {
    const clean = name.trim();
    if (!clean) return;
    onMutateNode((t) => {
      const current = t.review_gate ?? { artifacts: [], required: true };
      const list = current.artifacts ?? [];
      const next = list.includes(clean) ? list.filter((x) => x !== clean) : [...list, clean];
      t.review_gate = { ...current, artifacts: next };
    });
  };

  const toggleNodeSkill = (skillId: string) => {
    onMutateNode((t) => {
      const cur = t.skills ?? [];
      const next = cur.includes(skillId) ? cur.filter((x) => x !== skillId) : [...cur, skillId];
      t.skills = next.length > 0 ? next : undefined;
    });
  };

  const insertBriefToken = (token: string) => {
    onMutateNode((t) => {
      const prev = t.prompt_brief ?? "";
      t.prompt_brief = prev ? `${prev}${prev.endsWith(" ") ? "" : " "}${token}` : token;
    });
  };

  const resetAllOverrides = () => {
    onMutateNode((t) => {
      delete t.runtime;
      delete t.model;
      delete t.reasoning_effort;
      delete t.skills;
    });
  };

  const advancedCount =
    (node.when?.trim() ? 1 : 0) +
    (node.worktree && node.worktree !== "inherit" ? 1 : 0) +
    (node.join_policy && node.join_policy !== "all_success" ? 1 : 0) +
    (onFailureEnabled ? 1 : 0) +
    (outputs.length > 1 ? 1 : 0);

  return (
    <div className="zf-studio-inspector-stack">
      <div className="zf-studio-inspector-head">
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
          <Badge variant={isWorkflow ? "info" : "neutral"}>
            {isWorkflow ? (
              <>
                <FolderTree size={10} /> 子工作流
              </>
            ) : (
              "任务节点"
            )}
          </Badge>
          {node.dynamic && (
            <Badge variant="dynamic">
              <Layers size={10} /> 动态裂化
            </Badge>
          )}
          <code className="zf-mono zf-studio-id-chip">{node.id}</code>
        </div>
        {isWorkflow && (
          <Button variant="outline" size="xs" onClick={() => onEnterSubworkflow(node.id)}>
            <Maximize2 size={11} /> 进入子流画布
          </Button>
        )}
      </div>

      {/* 黄金第 1 项：做什么（名称 + 节点任务简报 prompt_brief） */}
      <fieldset
        disabled={readOnly}
        style={{ border: "none", padding: 0, margin: 0, minWidth: 0, display: "flex", flexDirection: "column", gap: 10 }}
      >
      <StudioSection title="1. 做什么" icon={<FileText size={12} />} defaultOpen>
        <Field label="节点名称">
          <Input
            value={node.name}
            placeholder="例如：需求澄清 / TDD 编码实现"
            onChange={(e) => {
              const val = e.target.value;
              onMutateNode((t) => {
                t.name = val;
              });
            }}
          />
        </Field>

        <Field
          label="节点任务简报（可选）"
          hint="下发给该节点的专属上下文指令，支持动态变量插值"
        >
          <Textarea
            rows={3}
            value={node.prompt_brief ?? ""}
            placeholder="例如：遵循 TDD 实现 {{task.title}}，重点覆盖边界条件..."
            onChange={(e) => {
              const val = e.target.value;
              onMutateNode((t) => {
                t.prompt_brief = val.trim() ? val : undefined;
              });
            }}
          />
          <div className="zf-studio-toggle-chips" style={{ marginTop: 4 }}>
            {DYNAMIC_TEMPLATE_VARS.map((v) => (
              <button
                key={v.token}
                type="button"
                className="zf-studio-toggle-chip"
                title={`插入 ${v.token}`}
                onClick={() => insertBriefToken(v.token)}
              >
                <Plus size={9} />
                <span>{v.label}</span>
              </button>
            ))}
            {workflowInputKeys.slice(0, 3).map((key) => (
              <button
                key={key}
                type="button"
                className="zf-studio-toggle-chip"
                title={`插入 {{inputs.${key}}}`}
                onClick={() => insertBriefToken(`{{inputs.${key}}}`)}
              >
                <Plus size={9} />
                <span className="zf-mono">inputs.{key}</span>
              </button>
            ))}
          </div>
        </Field>
      </StudioSection>

      {/* 黄金第 2 项：谁来做（Agent 选择 + 内联编辑 + Override Pill + 生效溯源） */}
      <StudioSection
        title="2. 谁来做"
        icon={<Bot size={12} />}
        badge={
          hasNodeOverrides ? (
            <Badge variant="dynamic">节点已覆写</Badge>
          ) : resolvedAgent ? (
            <Badge variant="neutral" mono>
              {resolvedAgent.id}
            </Badge>
          ) : undefined
        }
        action={
          onEditAgent ? (
            <div style={{ display: "inline-flex", gap: 4 }}>
              {resolvedAgent && (
                <Button
                  variant="ghost"
                  size="xs"
                  title={
                    isReadonlyPluginAgent(resolvedAgent)
                      ? "只读查看插件智能体详情（不可直接编辑）"
                      : "侧滑就地编辑该 Agent 预设（无需离开编排器）"
                  }
                  onClick={() => onEditAgent(resolvedAgent, "edit")}
                >
                  <Pencil size={11} /> {isReadonlyPluginAgent(resolvedAgent) ? "查看" : "编辑"}
                </Button>
              )}
              {!readOnly && (
                <Button
                  variant="ghost"
                  size="xs"
                  title={resolvedAgent ? "基于当前 Agent 派生新角色" : "就地新建 Agent 预设"}
                  onClick={() =>
                    onEditAgent(resolvedAgent ?? null, resolvedAgent ? "clone" : "create")
                  }
                >
                  {resolvedAgent ? <Copy size={11} /> : <Plus size={11} />}
                  {resolvedAgent ? "派生" : "新建"}
                </Button>
              )}
            </div>
          ) : undefined
        }
        defaultOpen
      >
        <Field label={isWorkflow ? "子工作流编排 Agent" : "执行 Agent"}>
          <Select
            value={selectAgentValue}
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
            {!isWorkflow && <option value="">跟随默认执行角色 (zf.core/worker)</option>}
            {selectAgentValue && !agents.some((a) => a.id === selectAgentValue) && (
              <option value={selectAgentValue}>
                {selectAgentValue.startsWith("agents/")
                  ? `${selectAgentValue}（工作流包内置）`
                  : `${selectAgentValue}（未在本地定义）`}
              </option>
            )}
            {sortedAgents.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name} ({a.id})
                {a.role_kind === "orchestrator" ? " · 编排" : ""}
              </option>
            ))}
          </Select>
        </Field>

        {/* Override Pill 就地微调区 */}
        <div className="zf-override-box">
          <div className="zf-override-box-head">
            <button
              type="button"
              className="zf-inline-disclosure-btn"
              onClick={() => setShowOverridePanel((prev) => !prev)}
            >
              <SlidersHorizontal size={11} />
              <span>本节点就地微调（模型 / 思考等级 / 追加 Skills）</span>
            </button>
            {hasNodeOverrides && (
              <button
                type="button"
                className="zf-override-reset-btn"
                title="清除本节点覆写，恢复完全继承 Agent"
                onClick={resetAllOverrides}
              >
                <RotateCcw size={10} /> 还原继承
              </button>
            )}
          </div>

          {showOverridePanel && (
            <div className="zf-override-box-body">
              <div className="zf-form-grid-2">
                <Field label="运行时覆写">
                  <Select
                    value={nodeOverrideRuntime}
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
                    <option value="">继承 Agent / 项目默认</option>
                    {runtimeConfigs
                      .filter((r) => r.enabled || r.runtime_id === nodeOverrideRuntime)
                      .map((r) => (
                        <option key={r.runtime_id} value={r.runtime_id}>
                          {r.display_name}
                        </option>
                      ))}
                  </Select>
                </Field>

                <Field label="模型覆写">
                  <Select
                    value={nodeOverrideModel}
                    onChange={(e) => {
                      const val = e.target.value;
                      onMutateNode((t) => {
                        t.model = val || undefined;
                        if (!val) delete t.reasoning_effort;
                      });
                    }}
                  >
                    <option value="">继承默认</option>
                    {nodeOverrideModel && !scannedModels.some((m) => m.id === nodeOverrideModel) && (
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
                <Field label="思考等级覆写">
                  <Select
                    value={nodeOverrideEffort}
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

              {sharedSkills.length > 0 && (
                <Field label="本节点追加 Skills" hint="与 Agent 自身 Skills 取并集">
                  <div className="zf-studio-toggle-chips">
                    {sharedSkills
                      .filter((sk) => sk.id !== "zf-core" && sk.id !== "zf-orchestrator")
                      .map((sk) => {
                        const active = nodeSkills.includes(sk.id);
                        return (
                          <button
                            key={sk.id}
                            type="button"
                            className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                            onClick={() => toggleNodeSkill(sk.id)}
                          >
                            {active && <Check size={10} />}
                            <span>{sk.name}</span>
                          </button>
                        );
                      })}
                  </div>
                </Field>
              )}
            </div>
          )}
        </div>

        {/* 生效配置溯源器 */}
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

      {/* 黄金第 3 项：交付产物与人工评审门禁 */}
      <StudioSection
        title="3. 交付与门禁"
        icon={<ShieldCheck size={12} />}
        badge={
          <div style={{ display: "inline-flex", gap: 4 }}>
            {artifacts.length > 0 && (
              <Badge variant="neutral" className="zf-tabular">
                {artifacts.length} 产物
              </Badge>
            )}
            {reviewGateEnabled && (
              <Badge variant={node.review_gate?.required ? "warn" : "info"}>
                {node.review_gate?.required ? "必审" : "可选审"}
              </Badge>
            )}
          </div>
        }
        action={
          <Button
            variant="ghost"
            size="xs"
            onClick={() =>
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
              })
            }
          >
            <Plus size={12} /> 产物
          </Button>
        }
        defaultOpen={artifacts.length > 0 || reviewGateEnabled}
      >
        {artifacts.length === 0 ? (
          <div className="zf-studio-empty-hint">
            未声明交付产物。声明后引擎会在节点完成时自动验收完整性并归档至金库。
          </div>
        ) : (
          <div className="zf-studio-subcard-list">
            {artifacts.map((art, idx) => {
              const pathOk = isValidSafeRelPath(art.path);
              const tplOk = !art.template?.trim() || isValidSafeRelPath(art.template);
              return (
                <div key={idx} className="zf-studio-subcard">
                  <div className="zf-studio-subcard-row">
                    <Field label="产物标识">
                      <Input
                        className="zf-mono"
                        value={art.name}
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
                                ? t.review_gate.artifacts.map((a) => (a === oldName ? nextVal : a))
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
                        onChange={(e) => {
                          const nextType = e.target.value as ArtifactType;
                          onMutateNode((t) => {
                            const list = [...(t.artifacts ?? [])];
                            if (list[idx]) {
                              list[idx] = {
                                ...list[idx],
                                type: nextType,
                                template: nextType === "markdown" ? list[idx].template : undefined,
                              };
                            }
                            t.artifacts = list;
                          });
                        }}
                      >
                        <option value="markdown">Markdown 文档</option>
                        <option value="code">代码补丁 (Code)</option>
                        <option value="binary">二进制产物</option>
                      </Select>
                    </Field>
                  </div>

                  <Field label="镜像路径" hint={!pathOk ? "须为不含 .. 的相对路径" : undefined}>
                    <Input
                      className="zf-mono"
                      value={art.path}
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
                    <Field label="校验模板（可选）" hint={!tplOk ? "须为安全相对路径" : undefined}>
                      <Input
                        className="zf-mono"
                        value={art.template ?? ""}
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

                  <div className="zf-studio-subcard-foot">
                    <label className="zf-studio-check-label">
                      <input
                        type="checkbox"
                        checked={art.required !== false}
                        onChange={(e) => {
                          const checked = e.target.checked;
                          onMutateNode((t) => {
                            const list = [...(t.artifacts ?? [])];
                            if (list[idx]) {
                              list[idx] = { ...list[idx], required: checked ? undefined : false };
                            }
                            t.artifacts = list;
                          });
                        }}
                      />
                      <span>必填交付件</span>
                    </label>
                    <Button
                      variant="ghost"
                      size="xs"
                      style={{ color: "var(--zf-err-fg)" }}
                      onClick={() =>
                        onMutateNode((t) => {
                          const removedName = t.artifacts?.[idx]?.name;
                          const next = (t.artifacts ?? []).filter((_, i) => i !== idx);
                          t.artifacts = next.length > 0 ? next : undefined;
                          if (removedName && t.review_gate) {
                            t.review_gate = {
                              ...t.review_gate,
                              artifacts: t.review_gate.artifacts.filter((a) => a !== removedName),
                            };
                          }
                        })
                      }
                    >
                      <Trash2 size={12} /> 移除
                    </Button>
                  </div>
                </div>
              );
            })}
          </div>
        )}

        <div className="zf-studio-divider" />

        <label className="zf-studio-check-label">
          <input
            type="checkbox"
            checked={reviewGateEnabled}
            onChange={(e) => {
              const enabled = e.target.checked;
              onMutateNode((t) => {
                if (enabled) {
                  t.review_gate = {
                    artifacts: (t.artifacts ?? []).map((a) => a.name).filter(Boolean),
                    required: true,
                    title: `请评审「${t.name}」交付产物`,
                  };
                } else {
                  delete t.review_gate;
                }
              });
            }}
          />
          <span>完成前触发 Gerrit 风格人工评审门禁</span>
        </label>

        {reviewGateEnabled && node.review_gate && (
          <>
            <label className="zf-studio-check-label">
              <input
                type="checkbox"
                checked={node.review_gate.required}
                onChange={(e) => {
                  const checked = e.target.checked;
                  onMutateNode((t) => {
                    if (t.review_gate) t.review_gate.required = checked;
                  });
                }}
              />
              <span>必须人工批准后才能放行（强制阻塞）</span>
            </label>

            <Field label="评审提示标题">
              <Input
                value={node.review_gate.title ?? ""}
                placeholder="例如：请评审技术方案 (Tech Spec)"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    if (t.review_gate) t.review_gate.title = val.trim() ? val : undefined;
                  });
                }}
              />
            </Field>

            <Field label="纳入评审的产物">
              {artifacts.length > 0 && (
                <div className="zf-studio-toggle-chips">
                  {artifacts
                    .filter((a) => a.name.trim())
                    .map((a) => {
                      const active = reviewArtifacts.includes(a.name);
                      return (
                        <button
                          key={a.name}
                          type="button"
                          className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                          onClick={() => toggleReviewArtifact(a.name)}
                        >
                          {active && <Check size={10} />}
                          <span className="zf-mono">{a.name}</span>
                        </button>
                      );
                    })}
                </div>
              )}
              <div className="zf-studio-inline-add" style={{ marginTop: 4 }}>
                <Input
                  className="zf-mono"
                  value={customReviewArt}
                  placeholder="补充继承产物名..."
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
            </Field>
          </>
        )}
      </StudioSection>

      {/* 黄金第 4 项：动态裂化能力 */}
      <StudioSection
        title="4. 动态裂化（核心亮点）"
        icon={<Layers size={12} />}
        badge={node.dynamic ? <Badge variant="dynamic">已开启</Badge> : undefined}
        defaultOpen={Boolean(node.dynamic)}
      >
        <label className="zf-studio-check-label">
          <input
            type="checkbox"
            checked={Boolean(node.dynamic)}
            onChange={(e) => {
              const checked = e.target.checked;
              onMutateNode((t) => {
                t.dynamic = checked || undefined;
                if (!checked) {
                  delete t.plan_source;
                  delete t.constraints;
                }
              });
            }}
          />
          <span>运行期按上游计划自动裂化为并发子任务 DAG</span>
        </label>

        {node.dynamic && (
          <>
            <Field
              label="上游计划来源"
              hint={
                planSourceInvalid
                  ? "格式须为 <节点ID>.<产物名>"
                  : "点选上游产出 zeroflow-plan/v1 块的交付件"
              }
            >
              <Input
                className="zf-mono"
                value={planSourceVal}
                placeholder="例如：task-split.task-plan"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.plan_source = val.trim() ? val : undefined;
                  });
                }}
              />
              {allArtifactRefs.filter((r) => r.nodeId !== node.id).length > 0 && (
                <div className="zf-studio-toggle-chips" style={{ marginTop: 4 }}>
                  {allArtifactRefs
                    .filter((r) => r.nodeId !== node.id)
                    .map((opt) => (
                      <button
                        key={opt.ref}
                        type="button"
                        className={`zf-studio-toggle-chip ${
                          planSourceVal === opt.ref ? "is-active" : ""
                        }`.trim()}
                        title={`${opt.nodeName} · ${opt.path}`}
                        onClick={() =>
                          onMutateNode((t) => {
                            t.plan_source = t.plan_source === opt.ref ? undefined : opt.ref;
                          })
                        }
                      >
                        <span className="zf-mono">{opt.ref}</span>
                      </button>
                    ))}
                </div>
              )}
            </Field>

            <div className="zf-form-grid-2">
              <Field label="子任务上限">
                <Input
                  type="number"
                  className="zf-mono"
                  min={1}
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
                  value={String(node.constraints?.max_concurrency ?? 3)}
                  onChange={(e) => {
                    const num = Number.parseInt(e.target.value, 10);
                    onMutateNode((t) => {
                      t.constraints = t.constraints ?? {};
                      t.constraints.max_concurrency = Number.isNaN(num) ? 3 : Math.max(1, num);
                    });
                  }}
                />
              </Field>
            </div>

            <Field label="Git Worktree 隔离">
              <Select
                value={node.worktree ?? "inherit"}
                onChange={(e) => {
                  const val = e.target.value as WorktreeMode;
                  onMutateNode((t) => {
                    t.worktree = val === "inherit" ? undefined : val;
                  });
                }}
              >
                <option value="inherit">继承工作区默认</option>
                <option value="isolated">每个子任务独立 Worktree 隔离（推荐并发研发）</option>
                <option value="none">不隔离（共享目录）</option>
              </Select>
            </Field>

            <label className="zf-studio-check-label">
              <input
                type="checkbox"
                checked={node.constraints?.approve_plan_before_expand ?? false}
                onChange={(e) => {
                  const checked = e.target.checked;
                  onMutateNode((t) => {
                    t.constraints = t.constraints ?? {};
                    t.constraints.approve_plan_before_expand = checked;
                  });
                }}
              />
              <span>裂化展开前先由人类审批计划（Plan Gate）</span>
            </label>

            <label className="zf-studio-check-label">
              <input
                type="checkbox"
                checked={node.constraints?.require_acyclic ?? true}
                onChange={(e) => {
                  const checked = e.target.checked;
                  onMutateNode((t) => {
                    t.constraints = t.constraints ?? {};
                    t.constraints.require_acyclic = checked;
                  });
                }}
              />
              <span>强制无环 DAG 校验</span>
            </label>
          </>
        )}
      </StudioSection>

      {/* 渐进折叠：高级流控与策略（将 20+ 低频工程字段统一收拢） */}
      <StudioSection
        title="高级流控与策略"
        icon={<SlidersHorizontal size={12} />}
        badge={
          advancedCount > 0 ? (
            <Badge variant="neutral" className="zf-tabular">
              {advancedCount} 项已配
            </Badge>
          ) : undefined
        }
        defaultOpen={false}
      >
        <div className="zf-form-grid-2">
          <Field
            label="节点 ID"
            hint={
              !idValid
                ? idDuplicate
                  ? "同级 ID 重复"
                  : "小写字母开头"
                : idChanged
                ? "失焦或回车生效"
                : undefined
            }
          >
            <Input
              className="zf-mono"
              value={idDraft}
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

        <div className="zf-form-grid-2">
          <Field label="节点类型">
            <Select
              value={kind}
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
              <option value="task">普通任务节点</option>
              <option value="workflow">嵌套子工作流</option>
            </Select>
          </Field>

          <Field label="汇聚策略">
            <Select
              value={node.join_policy ?? "all_success"}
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
        </div>

        {!node.dynamic && (
          <Field label="Git Worktree 隔离">
            <Select
              value={node.worktree ?? "inherit"}
              onChange={(e) => {
                const val = e.target.value as WorktreeMode;
                onMutateNode((t) => {
                  t.worktree = val === "inherit" ? undefined : val;
                });
              }}
            >
              <option value="inherit">继承工作区</option>
              <option value="isolated">独立隔离</option>
              <option value="none">不隔离</option>
            </Select>
          </Field>
        )}

        <Field label="条件执行表达式" hint="留空表示无条件执行">
          <Input
            className="zf-mono"
            value={node.when ?? ""}
            placeholder="例如：inputs.enable_test == true && rework_count < 3"
            onChange={(e) => {
              const val = e.target.value;
              onMutateNode((t) => {
                t.when = val.trim() ? val : undefined;
              });
            }}
          />
        </Field>

        <Field label="前置依赖（由画布连线自动推导）">
          {incomingDeps.length === 0 ? (
            <span className="zf-studio-empty-inline">无前置连线</span>
          ) : (
            <div className="zf-studio-chip-row">
              {incomingDeps.map((depId) => {
                const depNode = scopeNodes.find((n) => n.id === depId);
                return (
                  <Badge key={depId} variant="neutral" mono>
                    {depNode ? `${depNode.name} (${depId})` : depId}
                  </Badge>
                );
              })}
            </div>
          )}
        </Field>

        {/* 多出口端口管理 */}
        <div className="zf-studio-divider" />
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <strong style={{ fontSize: "var(--zf-text-xs)", display: "inline-flex", alignItems: "center", gap: 5 }}>
            <GitBranch size={11} /> 出口端口 ({outputs.length})
          </strong>
          <Button
            variant="ghost"
            size="xs"
            onClick={() =>
              onMutateNode((t) => {
                const list =
                  t.outputs && t.outputs.length > 0 ? [...t.outputs] : defaultOutputsForKind(kind);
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
            <Plus size={11} /> 添加出口
          </Button>
        </div>
        <div className="zf-studio-ports-editor">
          {outputs.map((port, idx, arr) => (
            <div key={idx} className="zf-studio-port-editor-row">
              <Input
                className="zf-mono"
                value={port.id}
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
              {arr.length > 1 ? (
                <Button
                  variant="ghost"
                  size="icon"
                  title="删除出口"
                  onClick={() =>
                    onMutateNode((t, curEdges) => {
                      const removedId = port.id;
                      t.outputs = (t.outputs ?? defaultOutputsForKind(kind)).filter(
                        (_, i) => i !== idx
                      );
                      return curEdges.filter(
                        (edge) =>
                          !(edge.source === t.id && (edge.source_output || "next") === removedId)
                      );
                    })
                  }
                >
                  <Trash2 size={12} />
                </Button>
              ) : (
                <span style={{ width: 28 }} />
              )}
            </div>
          ))}
        </div>

        {/* 失败返工策略 */}
        <div className="zf-studio-divider" />
        <label className="zf-studio-check-label">
          <input
            type="checkbox"
            checked={onFailureEnabled}
            onChange={(e) => {
              const enabled = e.target.checked;
              onMutateNode((t) => {
                if (enabled) t.on_failure = { max_reworks: 3 };
                else delete t.on_failure;
              });
            }}
          />
          <span>
            <AlertTriangle size={11} style={{ verticalAlign: "-1px", marginRight: 4 }} />
            配置失败定向返工策略
          </span>
        </label>

        {onFailureEnabled && node.on_failure && (
          <>
            <div className="zf-form-grid-2">
              <Field label="返工目标节点">
                <Select
                  value={node.on_failure.rework_to ?? ""}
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
                      {n.name} ({n.id})
                    </option>
                  ))}
                </Select>
              </Field>

              <Field label="最大返工次数">
                <Input
                  type="number"
                  className="zf-mono"
                  min={0}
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

            <Field label="返工粒度策略">
              <div className="zf-studio-toggle-chips">
                {FAILURE_STRATEGY_PRESETS.map((preset) => (
                  <button
                    key={preset}
                    type="button"
                    className={`zf-studio-toggle-chip ${
                      node.on_failure?.strategy === preset ? "is-active" : ""
                    }`.trim()}
                    onClick={() =>
                      onMutateNode((t) => {
                        t.on_failure = t.on_failure ?? { max_reworks: 3 };
                        t.on_failure.strategy =
                          t.on_failure.strategy === preset ? undefined : preset;
                      })
                    }
                  >
                    <span className="zf-mono">{preset}</span>
                  </button>
                ))}
              </div>
            </Field>
          </>
        )}

        {node.dynamic && agents.length > 0 && (
          <>
            <div className="zf-studio-divider" />
            <Field
              label="动态子任务允许使用的 Agent 白名单"
              hint={allowedAgents.length === 0 ? "留空表示允许全部" : `已限 ${allowedAgents.length} 个`}
            >
              <div className="zf-studio-toggle-chips">
                {agents.map((ag) => {
                  const active = allowedAgents.includes(ag.id);
                  return (
                    <button
                      key={ag.id}
                      type="button"
                      className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                      onClick={() =>
                        onMutateNode((t) => {
                          t.constraints = t.constraints ?? {};
                          const list = t.constraints.allowed_agents ?? [];
                          const next = list.includes(ag.id)
                            ? list.filter((x) => x !== ag.id)
                            : [...list, ag.id];
                          t.constraints.allowed_agents = next.length > 0 ? next : undefined;
                        })
                      }
                    >
                      {active && <Check size={10} />}
                      <span>{ag.name}</span>
                    </button>
                  );
                })}
              </div>
            </Field>
          </>
        )}
      </StudioSection>
      </fieldset>

      {!readOnly && (
        <div className="zf-studio-danger-bar">
          <Button variant="danger" size="sm" onClick={() => onDeleteNode(node.id)}>
            <Trash2 size={13} /> 删除节点
          </Button>
        </div>
      )}
    </div>
  );
}
