import { Plus, Trash2 } from "lucide-react";
import type { OutputKind } from "../../types";
import { isImeKeyEvent } from "../../utils/ime";
import { AssetPickerList, type AssetPickerItem } from "../config/AssetPickerList";
import {
  Badge,
  Button,
  DropdownMenu,
  Field,
  Input,
  SegmentedControl,
  Select,
  Switch,
  SwitchRow,
} from "../ui";
import {
  createDefaultSubWorkflow,
  DEFAULT_ORCHESTRATOR_AGENT,
  DEFAULT_WORKER_AGENT,
  defaultOutputsForKind,
  deriveIncomingDependencies,
  inferNodeKind,
  normalizeOutputKind,
  type ArtifactRefOption,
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
  upstreamArtifactRefs: ArtifactRefOption[];
  agentPickerItems: AssetPickerItem[];
  readOnly: boolean;
  idDraft: string;
  idValid: boolean;
  idDuplicate: boolean;
  idChanged: boolean;
  onChangeIdDraft: (val: string) => void;
  onCommitNodeId: () => void;
  onMutateNode: (
    fn: (node: StudioNodeData, edges: StudioEdgeData[]) => StudioEdgeData[] | void
  ) => void;
  onDeleteNode: (nodeId: string) => void;
}

/** 节点属性「流转」页签：流控与依赖、动态裂化、失败返工、出口端口与节点标识 */
export function NodeFlowTab({
  node,
  scopeNodes,
  scopeEdges,
  upstreamArtifactRefs,
  agentPickerItems,
  readOnly,
  idDraft,
  idValid,
  idDuplicate,
  idChanged,
  onChangeIdDraft,
  onCommitNodeId,
  onMutateNode,
  onDeleteNode,
}: Props) {
  const kind = inferNodeKind(node);
  const outputs =
    node.outputs && node.outputs.length > 0 ? node.outputs : defaultOutputsForKind(kind);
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

  const onFailureEnabled = Boolean(node.on_failure);
  const allowedAgents = node.constraints?.allowed_agents ?? [];
  const failureStrategyValue =
    node.on_failure?.strategy === "targeted_subtasks" ||
    node.on_failure?.strategy === "full_retry"
      ? node.on_failure.strategy
      : "default";

  return (
    <>
      {/* 1. 流控与依赖 */}
      <StudioSection title="流控与依赖" collapsible={false}>
        <div className="zf-form-grid-2">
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
        </div>

        <Field label="执行条件">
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

      {/* 2. 动态裂化（关闭时保持静默单行，开启后展开浅灰凹槽） */}
      <section className="zf-inspector-toggle-block">
        <div className="zf-inspector-toggle-head">
          <span className="zf-inspector-toggle-title">
            <span>动态裂化</span>
            {!node.dynamic && <span className="zf-inspector-toggle-sub">按计划并发拆分子任务</span>}
          </span>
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
        </div>

        {node.dynamic && (
          <div className="zf-inspector-well">
            <Field
              label="计划来源"
              hint={
                planSourceInvalid
                  ? "格式：节点.产物"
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
              <Field label="并行上限">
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
              label="无环校验"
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
              emptyText="不限"
              onChange={(next) => {
                onMutateNode((t) => {
                  t.constraints = t.constraints ?? {};
                  t.constraints.allowed_agents = next.length > 0 ? next : undefined;
                });
              }}
            />
          </div>
        )}
      </section>

      {/* 3. 失败返工（关闭时保持静默单行） */}
      <section className="zf-inspector-toggle-block">
        <div className="zf-inspector-toggle-head">
          <span className="zf-inspector-toggle-title">
            <span>失败返工</span>
            {!onFailureEnabled && <span className="zf-inspector-toggle-sub">自动退回重做</span>}
          </span>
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
        </div>

        {onFailureEnabled && node.on_failure && (
          <div className="zf-inspector-well">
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
                  <option value="">当前节点</option>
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
                size="sm"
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

            <Field label="升级模型" hint="连续返工后切换">
              <Input
                className="zf-mono"
                disabled={readOnly}
                value={node.on_failure.escalation_model ?? ""}
                placeholder="留空保持当前"
                onChange={(e) => {
                  const val = e.target.value.trim();
                  onMutateNode((t) => {
                    t.on_failure = t.on_failure ?? { max_reworks: 3 };
                    t.on_failure.escalation_model = val || undefined;
                  });
                }}
              />
            </Field>
          </div>
        )}
      </section>

      {/* 4. 出口端口 */}
      <StudioSection
        title="出口端口"
        badge={<span className="zf-subtab-count zf-tabular">{outputs.length}</span>}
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
                    kind: pid === "error" ? "error" : "next",
                    label: pid === "error" ? "异常" : `分支 ${idx}`,
                  });
                  t.outputs = list;
                })
              }
            >
              <Plus size={14} strokeWidth={1.5} /> 添加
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
                value={normalizeOutputKind(port.kind)}
                disabled={readOnly}
                aria-label="出口类型"
                onChange={(e) => {
                  const val = normalizeOutputKind(e.target.value) as OutputKind;
                  onMutateNode((t) => {
                    const list = t.outputs ? [...t.outputs] : defaultOutputsForKind(kind);
                    if (list[idx]) list[idx].kind = val;
                    t.outputs = list;
                  });
                }}
              >
                <option value="next">常规</option>
                <option value="error">异常</option>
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
                  <Trash2 size={14} strokeWidth={1.5} />
                </button>
              ) : (
                <span />
              )}
            </div>
          ))}
        </div>
      </StudioSection>

      {/* 5. 节点标识（默认折叠） */}
      <StudioSection title="节点标识" defaultOpen={false}>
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
              onChange={(e) => onChangeIdDraft(e.target.value)}
              onBlur={onCommitNodeId}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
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
              <Trash2 size={14} strokeWidth={1.5} /> 删除节点
            </Button>
          </div>
        )}
      </StudioSection>
    </>
  );
}
