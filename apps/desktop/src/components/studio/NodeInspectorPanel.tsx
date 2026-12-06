import { useEffect, useState } from "react";
import {
  AlertTriangle,
  Bot,
  Check,
  FileText,
  FolderTree,
  GitBranch,
  Layers,
  Maximize2,
  Plus,
  RotateCcw,
  ShieldCheck,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import type { AgentProfile, OutputKind, RuntimeView } from "../../types";
import { Badge, Button, Field, Input, Select } from "../ui";
import { AgentInheritanceSummary } from "./AgentInheritanceSummary";
import {
  createDefaultSubWorkflow,
  DEFAULT_ORCHESTRATOR_AGENT,
  DEFAULT_WORKER_AGENT,
  defaultOutputsForKind,
  deriveIncomingDependencies,
  inferNodeKind,
  isValidSafeRelPath,
  isValidSlug,
  normalizeAgentId,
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
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  onMutateNode: (
    fn: (node: StudioNodeData, edges: StudioEdgeData[]) => StudioEdgeData[] | void
  ) => void;
  onRenameNode: (oldId: string, newId: string) => void;
  onDeleteNode: (nodeId: string) => void;
  onEnterSubworkflow: (nodeId: string) => void;
}

const FAILURE_STRATEGY_PRESETS = ["targeted_subtasks", "full_retry"];

export function NodeInspectorPanel({
  node,
  scopeNodes,
  scopeEdges,
  allArtifactRefs,
  agents,
  runtimeConfigs,
  onMutateNode,
  onRenameNode,
  onDeleteNode,
  onEnterSubworkflow,
}: Props) {
  const kind = inferNodeKind(node);
  const isControl = kind === "start" || kind === "end";
  const isWorkflow = kind === "workflow";

  const [idDraftState, setIdDraftState] = useState({ forId: node.id, value: node.id });
  const [customReviewArt, setCustomReviewArt] = useState("");

  useEffect(() => {
    setIdDraftState({ forId: node.id, value: node.id });
    setCustomReviewArt("");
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

        <StudioSection title="基础配置" icon={<SlidersHorizontal size={12} />} defaultOpen>
          <div className="zf-form-grid-2">
            <Field label="名称 (name)">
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
            <Field label="排序序号 (order)">
              <Input
                type="number"
                className="zf-mono"
                value={String(node.order ?? 0)}
                onChange={(e) => {
                  const num = Number.parseInt(e.target.value, 10);
                  onMutateNode((t) => {
                    t.order = Number.isNaN(num) ? 0 : Math.max(0, num);
                  });
                }}
              />
            </Field>
          </div>

          {kind === "start" && primaryPort && (
            <Field label="入口出口名称 (outputs[0].label)">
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
              ? "开始节点由编排 Agent 自动管控，负责初始化工作流并向首个就绪节点派发，不可删除。"
              : "结束节点由编排 Agent 自动管控，负责收口验收与打包归档，不可删除。"}
          </div>
        </StudioSection>
      </div>
    );
  }

  const boundAgentNorm = isWorkflow
    ? normalizeAgentId(node.workflow?.orchestrator?.agent) || DEFAULT_ORCHESTRATOR_AGENT
    : normalizeAgentId(node.agent);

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

  const toggleReviewArtifact = (name: string) => {
    const clean = name.trim();
    if (!clean) return;
    onMutateNode((t) => {
      const current = t.review_gate ?? { artifacts: [], required: true };
      const list = current.artifacts ?? [];
      const next = list.includes(clean)
        ? list.filter((x) => x !== clean)
        : [...list, clean];
      t.review_gate = { ...current, artifacts: next };
    });
  };

  const toggleAllowedAgent = (agentId: string) => {
    onMutateNode((t) => {
      t.constraints = t.constraints ?? {};
      const list = t.constraints.allowed_agents ?? [];
      const next = list.includes(agentId)
        ? list.filter((x) => x !== agentId)
        : [...list, agentId];
      t.constraints.allowed_agents = next.length > 0 ? next : undefined;
    });
  };

  return (
    <div className="zf-studio-inspector-stack">
      <div className="zf-studio-inspector-head">
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
          <Badge variant={isWorkflow ? "info" : "neutral"}>
            {isWorkflow ? (
              <>
                <FolderTree size={10} /> 工作流节点
              </>
            ) : (
              "普通节点"
            )}
          </Badge>
          {node.dynamic && (
            <Badge variant="dynamic">
              <Layers size={10} /> 动态
            </Badge>
          )}
          <code className="zf-mono zf-studio-id-chip">{node.id}</code>
        </div>
        {isWorkflow && (
          <Button
            variant="outline"
            size="xs"
            onClick={() => onEnterSubworkflow(node.id)}
          >
            <Maximize2 size={11} /> 进入内部编排
          </Button>
        )}
      </div>

      {/* 1. 基础配置 */}
      <StudioSection title="基础配置" icon={<SlidersHorizontal size={12} />} defaultOpen>
        <Field label="节点名称 (name)">
          <Input
            value={node.name}
            placeholder="例如：需求澄清"
            onChange={(e) => {
              const val = e.target.value;
              onMutateNode((t) => {
                t.name = val;
              });
            }}
          />
        </Field>

        <div className="zf-form-grid-2">
          <Field
            label="节点 ID (id)"
            hint={
              !idValid
                ? idDuplicate
                  ? "同级 ID 重复"
                  : "小写字母开头 (a-z/0-9/-/_)"
                : idChanged
                ? "失焦或按回车生效"
                : undefined
            }
          >
            <Input
              className="zf-mono"
              value={idDraft}
              onChange={(e) => setIdDraftState({ forId: node.id, value: e.target.value })}
              onBlur={commitNodeId}
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.currentTarget.blur();
                }
              }}
            />
          </Field>

          <Field label="排序序号 (order)">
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

        <Field label="节点类型 (kind)">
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
            <option value="task">普通任务节点 (task)</option>
            <option value="workflow">子工作流节点 (workflow)</option>
          </Select>
        </Field>

        <div className="zf-form-grid-2">
          <Field label="Worktree 隔离 (worktree)">
            <Select
              value={node.worktree ?? "inherit"}
              onChange={(e) => {
                const val = e.target.value as WorktreeMode;
                onMutateNode((t) => {
                  t.worktree = val === "inherit" ? undefined : val;
                });
              }}
            >
              <option value="inherit">继承工作区 (inherit)</option>
              <option value="isolated">独立隔离 (isolated)</option>
              <option value="none">不隔离 (none)</option>
            </Select>
          </Field>

          <Field label="汇聚策略 (join_policy)">
            <Select
              value={node.join_policy ?? "all_success"}
              onChange={(e) => {
                const val = e.target.value as JoinPolicy;
                onMutateNode((t) => {
                  t.join_policy = val === "all_success" ? undefined : val;
                });
              }}
            >
              <option value="all_success">全部成功 (all_success)</option>
              <option value="fail_fast">快速失败 (fail_fast)</option>
              <option value="allow_partial_success">允许部分成功 (allow_partial_success)</option>
            </Select>
          </Field>
        </div>

        <Field
          label="执行条件 (when)"
          hint="可选只读表达式，留空表示无条件执行"
        >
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

        <Field label="前置依赖 (depends_on)" hint="由画布非异常连线自动推导">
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
      </StudioSection>

      {/* 2. Agent 绑定（无 skill/mcp/cli/提示词/runtime/模型/思考等级编辑） */}
      <StudioSection
        title={isWorkflow ? "子工作流编排 Agent" : "执行 Agent"}
        icon={<Bot size={12} />}
        badge={
          boundAgentNorm ? (
            <Badge variant="neutral" mono>
              {boundAgentNorm}
            </Badge>
          ) : undefined
        }
        defaultOpen
      >
        <Field label={isWorkflow ? "编排 Agent (workflow.orchestrator.agent)" : "Agent (agent)"}>
          <Select
            value={boundAgentNorm}
            onChange={(e) => {
              const val = e.target.value;
              onMutateNode((t) => {
                if (isWorkflow) {
                  t.workflow = t.workflow ?? createDefaultSubWorkflow(t.order || 1);
                  t.workflow.orchestrator = { agent: val || DEFAULT_ORCHESTRATOR_AGENT };
                } else {
                  t.agent = val || undefined;
                }
              });
            }}
          >
            {!isWorkflow && <option value="">未指定</option>}
            {boundAgentNorm && !agents.some((a) => a.id === boundAgentNorm) && (
              <option value={boundAgentNorm}>{boundAgentNorm}（未在本地定义）</option>
            )}
            {sortedAgents.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name} ({a.id})
                {a.role_kind === "orchestrator" ? " · 编排" : ""}
              </option>
            ))}
          </Select>
        </Field>

        <AgentInheritanceSummary
          agentRef={boundAgentNorm}
          agents={agents}
          runtimeConfigs={runtimeConfigs}
        />
      </StudioSection>

      {/* 3. 出口端口 */}
      <StudioSection
        title="出口端口 (outputs)"
        icon={<GitBranch size={12} />}
        badge={
          <Badge variant="neutral" className="zf-tabular">
            {outputs.length}
          </Badge>
        }
        action={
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
            <Plus size={12} /> 添加
          </Button>
        }
        defaultOpen
      >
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
                placeholder="名称"
                aria-label="出口名称"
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
                  aria-label="删除出口"
                  onClick={() =>
                    onMutateNode((t, curEdges) => {
                      const removedId = port.id;
                      const list = (t.outputs ?? defaultOutputsForKind(kind)).filter(
                        (_, i) => i !== idx
                      );
                      t.outputs = list;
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
                  <Trash2 size={12} />
                </Button>
              ) : (
                <span style={{ width: 28 }} />
              )}
            </div>
          ))}
        </div>
      </StudioSection>

      {/* 4. 交付产物 */}
      <StudioSection
        title="交付产物 (artifacts)"
        icon={<FileText size={12} />}
        badge={
          artifacts.length > 0 ? (
            <Badge variant="neutral" className="zf-tabular">
              {artifacts.length}
            </Badge>
          ) : undefined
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
            <Plus size={12} /> 添加
          </Button>
        }
        defaultOpen={artifacts.length > 0}
      >
        {artifacts.length === 0 ? (
          <div className="zf-studio-empty-hint">
            未配置节点交付产物。配置后，编排 Agent 将在节点完成时自动验收产物齐全性。
          </div>
        ) : (
          <div className="zf-studio-subcard-list">
            {artifacts.map((art, idx) => {
              const pathOk = isValidSafeRelPath(art.path);
              const tplOk = !art.template?.trim() || isValidSafeRelPath(art.template);
              return (
                <div key={idx} className="zf-studio-subcard">
                  <div className="zf-studio-subcard-row">
                    <Field label="名称 (name)">
                      <Input
                        className="zf-mono"
                        value={art.name}
                        placeholder="prd"
                        onChange={(e) => {
                          const val = e.target.value;
                          onMutateNode((t) => {
                            const list = [...(t.artifacts ?? [])];
                            const oldName = list[idx]?.name;
                            if (list[idx]) {
                              list[idx] = { ...list[idx], name: val };
                            }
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
                                artifacts: Array.from(
                                  new Set(mapped.map((a) => a.trim()).filter(Boolean))
                                ),
                              };
                            }
                          });
                        }}
                      />
                    </Field>
                    <Field label="类型 (type)">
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
                        <option value="markdown">markdown</option>
                        <option value="code">code</option>
                        <option value="binary">binary</option>
                      </Select>
                    </Field>
                  </div>

                  <Field
                    label="相对路径 (path)"
                    hint={!pathOk ? "必须为不含 .. 的相对路径" : undefined}
                  >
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
                    <Field
                      label="模板路径 (template，可选)"
                      hint={!tplOk ? "必须为不含 .. 的相对路径" : undefined}
                    >
                      <Input
                        className="zf-mono"
                        value={art.template ?? ""}
                        placeholder="例如：builtins/templates/prd.md"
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
                              list[idx] = {
                                ...list[idx],
                                required: checked ? undefined : false,
                              };
                            }
                            t.artifacts = list;
                          });
                        }}
                      />
                      <span>必填交付件 (required)</span>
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
                      <Trash2 size={12} /> 删除
                    </Button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </StudioSection>

      {/* 5. 人工评审门禁 */}
      <StudioSection
        title="人工评审门禁 (review_gate)"
        icon={<ShieldCheck size={12} />}
        badge={
          reviewGateEnabled ? (
            <Badge variant={node.review_gate?.required ? "warn" : "info"}>
              {node.review_gate?.required ? "必审" : "可选"}
            </Badge>
          ) : undefined
        }
        defaultOpen={reviewGateEnabled}
      >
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
          <span>节点完成前触发人工评审门禁</span>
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
              <span>必须人工审批通过才能放行 (required)</span>
            </label>

            <Field label="评审标题 (title)">
              <Input
                value={node.review_gate.title ?? ""}
                placeholder="例如：请评审需求澄清文档 (PRD)"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    if (t.review_gate) {
                      t.review_gate.title = val.trim() ? val : undefined;
                    }
                  });
                }}
              />
            </Field>

            <Field label="关联评审产物 (artifacts)">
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

              {reviewArtifacts.filter(
                (name) => name.trim() && !artifacts.some((a) => a.name === name)
              ).length > 0 && (
                <div className="zf-studio-toggle-chips" style={{ marginTop: 4 }}>
                  {reviewArtifacts
                    .filter((name) => name.trim() && !artifacts.some((a) => a.name === name))
                    .map((extra) => (
                      <button
                        key={extra}
                        type="button"
                        className="zf-studio-toggle-chip is-active"
                        title="点击移除"
                        onClick={() => toggleReviewArtifact(extra)}
                      >
                        <Check size={10} />
                        <span className="zf-mono">{extra}</span>
                      </button>
                    ))}
                </div>
              )}

              <div className="zf-studio-inline-add">
                <Input
                  className="zf-mono"
                  value={customReviewArt}
                  placeholder="补充产物名（如子工作流继承产物）"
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

      {/* 6. 动态拆分与约束 */}
      <StudioSection
        title="动态拆分与约束 (dynamic)"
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
          <span>允许运行时动态裂化为子任务 DAG (dynamic)</span>
        </label>

        {node.dynamic && (
          <>
            <Field
              label="计划来源 (plan_source)"
              hint={
                planSourceInvalid
                  ? "格式必须为 <node_id>.<artifact_name>"
                  : "可选：引用上游节点产物中的 zeroflow-plan 块"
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
              <Field label="最大节点数 (max_nodes)">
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

              <Field label="最大并发数 (max_concurrency)">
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
              <span>强制无环 DAG 校验 (require_acyclic)</span>
            </label>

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
              <span>展开前需人工审批计划 (approve_plan_before_expand)</span>
            </label>

            <Field
              label="允许使用的 Agent 白名单 (allowed_agents)"
              hint={allowedAgents.length === 0 ? "未选则允许全部 Agent" : `已限 ${allowedAgents.length} 个`}
            >
              <div className="zf-studio-toggle-chips">
                {agents.map((ag) => {
                  const active = allowedAgents.includes(ag.id);
                  return (
                    <button
                      key={ag.id}
                      type="button"
                      className={`zf-studio-toggle-chip ${active ? "is-active" : ""}`.trim()}
                      onClick={() => toggleAllowedAgent(ag.id)}
                    >
                      {active && <Check size={10} />}
                      <span>{ag.name}</span>
                      <code className="zf-mono" style={{ opacity: 0.7 }}>
                        {ag.id}
                      </code>
                    </button>
                  );
                })}
              </div>
            </Field>
          </>
        )}
      </StudioSection>

      {/* 7. 失败与返工策略 */}
      <StudioSection
        title="失败与返工策略 (on_failure)"
        icon={<RotateCcw size={12} />}
        badge={
          onFailureEnabled ? (
            <Badge variant="err">
              <AlertTriangle size={10} /> 已配置
            </Badge>
          ) : undefined
        }
        defaultOpen={onFailureEnabled}
      >
        <label className="zf-studio-check-label">
          <input
            type="checkbox"
            checked={onFailureEnabled}
            onChange={(e) => {
              const enabled = e.target.checked;
              onMutateNode((t) => {
                if (enabled) {
                  t.on_failure = {
                    max_reworks: 3,
                  };
                } else {
                  delete t.on_failure;
                }
              });
            }}
          />
          <span>配置失败返工策略</span>
        </label>

        {onFailureEnabled && node.on_failure && (
          <>
            <div className="zf-form-grid-2">
              <Field label="返工目标节点 (rework_to)">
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
                  {node.on_failure.rework_to &&
                    !siblingWorkNodes.some((n) => n.id === node.on_failure?.rework_to) && (
                      <option value={node.on_failure.rework_to}>
                        {node.on_failure.rework_to}
                      </option>
                    )}
                  {siblingWorkNodes.map((n) => (
                    <option key={n.id} value={n.id}>
                      {n.name} ({n.id})
                    </option>
                  ))}
                </Select>
              </Field>

              <Field label="最大返工次数 (max_reworks)">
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

            <Field label="返工策略 (strategy)">
              <Input
                className="zf-mono"
                value={node.on_failure.strategy ?? ""}
                placeholder="可选，如 targeted_subtasks"
                onChange={(e) => {
                  const val = e.target.value;
                  onMutateNode((t) => {
                    t.on_failure = t.on_failure ?? { max_reworks: 3 };
                    t.on_failure.strategy = val.trim() ? val : undefined;
                  });
                }}
              />
              <div className="zf-studio-toggle-chips" style={{ marginTop: 4 }}>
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
      </StudioSection>

      <div className="zf-studio-danger-bar">
        <Button variant="danger" size="sm" onClick={() => onDeleteNode(node.id)}>
          <Trash2 size={13} /> 删除节点
        </Button>
      </div>
    </div>
  );
}
