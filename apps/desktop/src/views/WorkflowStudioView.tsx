import { useCallback, useEffect, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  MarkerType,
  ReactFlow,
  addEdge,
  useEdgesState,
  useNodesState,
  type Connection,
  type Edge,
  type Node,
  type NodeChange,
} from "@xyflow/react";
import yaml from "js-yaml";
import {
  Check,
  Code2,
  Layers,
  LayoutGrid,
  Lock,
  Plus,
  SlidersHorizontal,
  Trash2,
  Upload,
} from "lucide-react";
import { api } from "../api";
import {
  StudioFlowNode,
  type StudioFlowNodeData,
} from "../components/studio/StudioFlowNode";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  Textarea,
  ToastBanner,
} from "../components/ui";
import { useTheme } from "../theme/ThemeProvider";
import type {
  AgentProfile,
  MarketEntry,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
  WorkflowValidationResult,
} from "../types";

interface StudioArtifact {
  name: string;
  type: "markdown" | "code" | "binary";
  template?: string;
  path: string;
}

interface StudioStep {
  id: string;
  order: number;
  name: string;
  depends_on?: string[];
  agent?: string;
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  skills?: string[];
  mcp?: string[];
  cli?: string[];
  artifacts?: StudioArtifact[];
}

interface StudioNodeData {
  id: string;
  order: number;
  name: string;
  mode?: "standard" | "dynamic_dag";
  depends_on?: string[];
  agent?: string;
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  skills?: string[];
  mcp?: string[];
  cli?: string[];
  steps?: StudioStep[];
  artifacts?: StudioArtifact[];
  review_gate?: { artifacts: string[]; required: boolean; title?: string };
  plan_source?: string;
  constraints?: {
    max_nodes?: number;
    max_concurrency?: number;
    require_acyclic?: boolean;
    approve_plan_before_expand?: boolean;
  };
  item_template?: {
    worktree?: string;
    steps?: StudioStep[];
  };
}

interface StudioWorkflowDoc {
  schema: string;
  id: string;
  name: string;
  version: string;
  description?: string;
  orchestrator: {
    agent: string;
    runtime?: string;
    model?: string;
    reasoning_effort?: string;
  };
  shared?: {
    runtime?: string;
    model?: string;
    reasoning_effort?: string;
    skills?: string[];
    mcp?: string[];
    hooks?: string[];
    cli?: string[];
  };
  nodes: StudioNodeData[];
}

const NODE_TYPES = {
  studioNode: StudioFlowNode,
};

const DEFAULT_STUDIO_YAML = `schema: zeroflow/v1
id: custom-delivery
name: 自定义交付流
version: 1.0.0
description: 自定义工作流
orchestrator:
  agent: orchestrator
shared:
  skills: [zf-artifact-protocol, zf-approval-protocol]
  mcp: [zeroflow-core]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: analyst
    artifacts:
      - name: prd
        type: markdown
        template: builtins/templates/prd.md
        path: review/prd.md
    review_gate:
      artifacts: [prd]
      required: true
  - id: task-split
    order: 2
    name: 开发任务拆分
    depends_on: [clarify]
    agent: planner
    artifacts:
      - name: task-plan
        type: markdown
        template: builtins/templates/task-plan.md
        path: plan/tasks.md
  - id: dev-tasks
    order: 3
    name: 开发任务执行
    depends_on: [task-split]
    mode: dynamic_dag
    plan_source: task-split.task-plan
    constraints:
      max_nodes: 20
      max_concurrency: 3
      require_acyclic: true
      approve_plan_before_expand: true
    item_template:
      worktree: isolated
      steps:
        - id: implement
          order: 1
          name: 编码实现
          agent: developer
`;

interface Props {
  marketEntries: MarketEntry[];
  runtimeConfigs: RuntimeView[];
  agents: AgentProfile[];
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  onPublished: () => Promise<void>;
}

function toggleArrayItem(arr: string[] | undefined, value: string): string[] | undefined {
  const list = arr ?? [];
  const next = list.includes(value) ? list.filter((x) => x !== value) : [...list, value];
  return next.length > 0 ? next : undefined;
}

function parseCommaCli(raw: string): string[] | undefined {
  const arr = raw
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  return arr.length > 0 ? arr : undefined;
}

export function WorkflowStudioView({
  marketEntries,
  runtimeConfigs,
  agents,
  sharedSkills,
  sharedMcps,
  onPublished,
}: Props) {
  const { resolvedMode } = useTheme();
  const [yamlText, setYamlText] = useState(DEFAULT_STUDIO_YAML);
  const [nodes, setNodes, onNodesChange] = useNodesState<Node<StudioFlowNodeData>>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [inspectorTab, setInspectorTab] = useState<"props" | "shared" | "yaml">("yaml");
  const [loadEntryKey, setLoadEntryKey] = useState<string>("");
  const [validation, setValidation] = useState<WorkflowValidationResult | null>(null);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const positionsRef = useRef<Record<string, { x: number; y: number }>>({});

  const parseDoc = (): StudioWorkflowDoc | null => {
    try {
      return yaml.load(yamlText) as StudioWorkflowDoc;
    } catch {
      return null;
    }
  };

  const handleNodesChange = useCallback(
    (changes: NodeChange<Node<StudioFlowNodeData>>[]) => {
      for (const ch of changes) {
        if (ch.type === "position" && ch.position) {
          positionsRef.current[ch.id] = { x: ch.position.x, y: ch.position.y };
        }
      }
      onNodesChange(changes);
    },
    [onNodesChange]
  );

  const syncGraphFromYaml = useCallback(
    (sourceYaml: string, explicitPositions?: Record<string, { x: number; y: number }>) => {
      try {
        const doc = yaml.load(sourceYaml) as StudioWorkflowDoc;
        if (!doc || !Array.isArray(doc.nodes)) return;
        const rfNodes: Node<StudioFlowNodeData>[] = doc.nodes.map((n, idx) => {
          const saved = explicitPositions?.[n.id] ?? positionsRef.current[n.id];
          const pos = saved ?? { x: 60 + idx * 270, y: 120 + (idx % 2) * 50 };
          positionsRef.current[n.id] = pos;
          return {
            id: n.id,
            type: "studioNode",
            position: pos,
            data: {
              order: n.order ?? idx + 1,
              title: n.name,
              mode: n.mode === "dynamic_dag" ? "dynamic_dag" : "standard",
              runtime: n.runtime ?? doc.shared?.runtime,
              agent: n.agent,
            },
          };
        });
        const rfEdges: Edge[] = [];
        for (const n of doc.nodes) {
          for (const dep of n.depends_on ?? []) {
            rfEdges.push({
              id: `${dep}->${n.id}`,
              source: dep,
              target: n.id,
              markerEnd: { type: MarkerType.ArrowClosed },
            });
          }
        }
        setNodes(rfNodes);
        setEdges(rfEdges);
      } catch {
        // ignore syntax errors while typing YAML
      }
    },
    [setNodes, setEdges]
  );

  const autoTopologicalLayout = () => {
    const doc = parseDoc();
    if (!doc || !Array.isArray(doc.nodes)) return;
    const depth = new Map<string, number>();
    const byId = new Map(doc.nodes.map((n) => [n.id, n]));
    const calcDepth = (id: string, visiting = new Set<string>()): number => {
      if (depth.has(id)) return depth.get(id)!;
      if (visiting.has(id)) return 0;
      visiting.add(id);
      const spec = byId.get(id);
      const deps = spec?.depends_on ?? [];
      const d = deps.length === 0 ? 0 : Math.max(...deps.map((p) => calcDepth(p, visiting) + 1));
      visiting.delete(id);
      depth.set(id, d);
      return d;
    };
    const rowCounters = new Map<number, number>();
    const nextPositions: Record<string, { x: number; y: number }> = {};
    for (const n of doc.nodes) {
      const col = calcDepth(n.id);
      const row = rowCounters.get(col) ?? 0;
      rowCounters.set(col, row + 1);
      nextPositions[n.id] = { x: 60 + col * 280, y: 80 + row * 135 };
    }
    positionsRef.current = nextPositions;
    syncGraphFromYaml(yamlText, nextPositions);
  };

  const handleLoadFromMarket = async (entryVal: string) => {
    setLoadEntryKey(entryVal);
    if (!entryVal) return;
    const [id, version] = entryVal.split("@");
    const [loadedYaml, layoutJson] = await Promise.all([
      api.marketGetYaml(id, version),
      api.marketGetLayout(id, version).catch(() => null),
    ]);
    let parsedPos: Record<string, { x: number; y: number }> | undefined;
    if (layoutJson) {
      try {
        const parsed = JSON.parse(layoutJson) as {
          nodes?: Record<string, { x: number; y: number }>;
        };
        if (parsed.nodes) {
          parsedPos = parsed.nodes;
          positionsRef.current = parsed.nodes;
        }
      } catch {
        // ignore invalid layout json
      }
    } else {
      positionsRef.current = {};
    }
    setSelectedNodeId(null);
    setYamlText(loadedYaml);
    syncGraphFromYaml(loadedYaml, parsedPos);
    setStatusMsg(`已载入 ${id}@${version}`);
  };

  const updateDoc = (mutator: (doc: StudioWorkflowDoc) => void) => {
    const doc = parseDoc();
    if (!doc) return;
    mutator(doc);
    const nextYaml = yaml.dump(doc, { lineWidth: 100 });
    setYamlText(nextYaml);
    syncGraphFromYaml(nextYaml);
  };

  const deleteNode = (nodeId: string) => {
    updateDoc((doc) => {
      doc.nodes = doc.nodes
        .filter((n) => n.id !== nodeId)
        .map((n, idx) => ({
          ...n,
          order: idx + 1,
          depends_on: n.depends_on?.filter((d) => d !== nodeId),
        }));
      delete positionsRef.current[nodeId];
    });
    setSelectedNodeId(null);
    setInspectorTab("yaml");
  };

  useEffect(() => {
    syncGraphFromYaml(yamlText);
  }, [syncGraphFromYaml]);

  const onConnect = (conn: Connection) => {
    if (!conn.source || !conn.target || conn.source === conn.target) return;
    setEdges((eds) => addEdge({ ...conn, markerEnd: { type: MarkerType.ArrowClosed } }, eds));
    updateDoc((doc) => {
      const target = doc.nodes.find((n) => n.id === conn.target);
      if (target) {
        target.depends_on = Array.from(new Set([...(target.depends_on ?? []), conn.source!]));
      }
    });
  };

  const addNode = (mode: "standard" | "dynamic_dag") => {
    updateDoc((doc) => {
      const order = doc.nodes.length + 1;
      const id = mode === "dynamic_dag" ? `dyn-node-${order}` : `node-${order}`;
      const newNode: StudioNodeData =
        mode === "dynamic_dag"
          ? {
              id,
              order,
              name: "新动态节点",
              mode: "dynamic_dag",
              plan_source: `${doc.nodes[0]?.id ?? "node-1"}.plan`,
              constraints: {
                max_nodes: 20,
                max_concurrency: 3,
                require_acyclic: true,
                approve_plan_before_expand: true,
              },
              item_template: {
                worktree: "isolated",
                steps: [{ id: "implement", order: 1, name: "执行", agent: "developer" }],
              },
            }
          : {
              id,
              order,
              name: `新节点 ${order}`,
              agent: "developer",
            };
      doc.nodes.push(newNode);
      setSelectedNodeId(id);
      setInspectorTab("props");
    });
  };

  const handleValidate = async () => {
    const res = await api.validateWorkflowYaml(yamlText);
    setValidation(res);
  };

  const handlePublish = async () => {
    const doc = parseDoc();
    if (!doc) {
      setStatusMsg("YAML 语法无效");
      return;
    }
    const res = await api.validateWorkflowYaml(yamlText);
    setValidation(res);
    if (!res.valid) return;

    const layoutObj = {
      schema: "zeroflow-layout/v1",
      nodes: Object.fromEntries(
        nodes.map((n) => [n.id, { x: n.position.x, y: n.position.y, collapsed: false }])
      ),
    };
    const entry = await api.marketPublishFromYaml(
      doc.id,
      doc.name,
      doc.version,
      doc.description ?? "",
      ["studio"],
      yamlText,
      JSON.stringify(layoutObj, null, 2)
    );
    await onPublished();
    setStatusMsg(`已发布 ${entry.id}@${entry.version}`);
  };

  const doc = parseDoc();
  const activeNode = doc?.nodes.find((n) => n.id === selectedNodeId) ?? null;

  const resolveRuntimeForNode = (node: StudioNodeData | null): RuntimeView | null => {
    if (!node) return null;
    const nodeAgent = agents.find((a) => a.id === node.agent);
    const effRtId = node.runtime || nodeAgent?.runtime_id || doc?.shared?.runtime || "";
    return runtimeConfigs.find((r) => r.runtime_id === effRtId) ?? null;
  };

  const nodeRt = resolveRuntimeForNode(activeNode);
  const nodeModels = nodeRt?.scan?.models ?? [];
  const nodeSelectedModelObj = nodeModels.find((m) => m.id === activeNode?.model) ?? null;
  const nodeDefaultModelObj =
    nodeModels.find((m) => m.id === nodeRt?.default_model) ??
    nodeModels.find((m) => m.is_default) ??
    nodeModels[0] ??
    null;
  const nodeEfforts = (nodeSelectedModelObj ?? nodeDefaultModelObj)?.supported_reasoning_efforts ?? [];

  const orchRt = runtimeConfigs.find((r) => r.runtime_id === (doc?.orchestrator?.runtime ?? "")) ?? null;
  const orchModels = orchRt?.scan?.models ?? [];
  const orchModelObj =
    orchModels.find((m) => m.id === doc?.orchestrator?.model) ??
    orchModels.find((m) => m.id === orchRt?.default_model) ??
    orchModels.find((m) => m.is_default) ??
    orchModels[0] ??
    null;
  const orchEfforts = orchModelObj?.supported_reasoning_efforts ?? [];

  const sharedRt = runtimeConfigs.find((r) => r.runtime_id === (doc?.shared?.runtime ?? "")) ?? null;
  const sharedModels = sharedRt?.scan?.models ?? [];
  const sharedModelObj =
    sharedModels.find((m) => m.id === doc?.shared?.model) ??
    sharedModels.find((m) => m.id === sharedRt?.default_model) ??
    sharedModels.find((m) => m.is_default) ??
    sharedModels[0] ??
    null;
  const sharedEfforts = sharedModelObj?.supported_reasoning_efforts ?? [];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-actions">
          <Button variant="secondary" size="sm" onClick={() => addNode("standard")}>
            <Plus size={14} /> 节点
          </Button>
          <Button variant="secondary" size="sm" onClick={() => addNode("dynamic_dag")}>
            <Plus size={14} /> 动态 DAG
          </Button>
          <Button variant="secondary" size="sm" onClick={autoTopologicalLayout}>
            <LayoutGrid size={14} /> 自动布局
          </Button>
          <div style={{ width: 200 }}>
            <Select
              value={loadEntryKey}
              onChange={(e) => void handleLoadFromMarket(e.target.value)}
            >
              <option value="">载入模板...</option>
              {marketEntries.map((m) => (
                <option key={`${m.id}@${m.version}`} value={`${m.id}@${m.version}`}>
                  {m.name} ({m.id}@{m.version})
                </option>
              ))}
            </Select>
          </div>
        </div>

        <div className="zf-view-actions">
          <Button variant="secondary" size="sm" onClick={() => void handleValidate()}>
            <Check size={14} /> 校验
          </Button>
          <Button variant="primary" size="sm" onClick={() => void handlePublish()}>
            <Upload size={14} /> 发布
          </Button>
        </div>
      </div>

      {validation && (
        <ToastBanner
          tone={validation.valid ? "ok" : "err"}
          onClose={() => setValidation(null)}
        >
          {validation.valid
            ? `校验通过：${validation.id}@${validation.version}（${validation.node_count} 节点）`
            : `校验失败：${validation.error}`}
        </ToastBanner>
      )}
      {statusMsg && (
        <ToastBanner tone="info" onClose={() => setStatusMsg(null)}>
          {statusMsg}
        </ToastBanner>
      )}

      <div className="zf-studio-grid">
        <Panel>
          <div className="zf-studio-canvas">
            <ReactFlow
              colorMode={resolvedMode}
              nodes={nodes}
              edges={edges}
              nodeTypes={NODE_TYPES}
              onNodesChange={handleNodesChange}
              onEdgesChange={onEdgesChange}
              onConnect={onConnect}
              onNodeClick={(_, n) => {
                setSelectedNodeId(n.id);
                setInspectorTab("props");
              }}
              onPaneClick={() => setSelectedNodeId(null)}
              onInit={(instance) => {
                window.requestAnimationFrame(() => {
                  void instance.fitView({ padding: 0.22 });
                });
              }}
              fitView
              fitViewOptions={{ padding: 0.2 }}
              minZoom={0.25}
              maxZoom={1.6}
            >
              <Background
                variant={BackgroundVariant.Dots}
                gap={18}
                size={1.2}
                color="var(--zf-border-default)"
              />
              <Controls />
            </ReactFlow>
          </div>
        </Panel>

        <Panel>
          <PanelHeader>
            <SegmentedControl<"props" | "shared" | "yaml">
              fullWidth
              value={inspectorTab}
              onChange={setInspectorTab}
              options={[
                {
                  value: "props",
                  label: activeNode ? `节点 · ${activeNode.id}` : "节点",
                  icon: <SlidersHorizontal size={12} />,
                },
                {
                  value: "shared",
                  label: "工作流",
                  icon: <Layers size={12} />,
                },
                {
                  value: "yaml",
                  label: "YAML",
                  icon: <Code2 size={12} />,
                },
              ]}
            />
          </PanelHeader>

          <PanelBody>
            {inspectorTab === "props" ? (
              activeNode ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <Field label="名称">
                    <Input
                      value={activeNode.name}
                      onChange={(e) =>
                        updateDoc((d) => {
                          const target = d.nodes.find((n) => n.id === activeNode.id);
                          if (target) target.name = e.target.value;
                        })
                      }
                    />
                  </Field>

                  <Field label="Agent">
                    <Select
                      value={activeNode.agent ?? ""}
                      onChange={(e) =>
                        updateDoc((d) => {
                          const target = d.nodes.find((n) => n.id === activeNode.id);
                          if (target) target.agent = e.target.value || undefined;
                        })
                      }
                    >
                      <option value="">未指定</option>
                      {activeNode.agent && !agents.some((a) => a.id === activeNode.agent) && (
                        <option value={activeNode.agent}>{activeNode.agent}</option>
                      )}
                      {agents.map((a) => (
                        <option key={a.id} value={a.id}>
                          {a.name} ({a.id})
                        </option>
                      ))}
                    </Select>
                  </Field>

                  <Field label="Runtime">
                    <Select
                      value={activeNode.runtime ?? ""}
                      onChange={(e) =>
                        updateDoc((d) => {
                          const target = d.nodes.find((n) => n.id === activeNode.id);
                          if (target) {
                            target.runtime = e.target.value || undefined;
                            target.model = undefined;
                            target.reasoning_effort = undefined;
                          }
                        })
                      }
                    >
                      <option value="">跟随默认</option>
                      {runtimeConfigs.map((rt) => (
                        <option key={rt.runtime_id} value={rt.runtime_id}>
                          {rt.display_name} ({rt.runtime_id})
                        </option>
                      ))}
                    </Select>
                  </Field>

                  <Field label="模型">
                    <Select
                      value={activeNode.model ?? ""}
                      disabled={!nodeRt && !activeNode.model}
                      onChange={(e) =>
                        updateDoc((d) => {
                          const target = d.nodes.find((n) => n.id === activeNode.id);
                          if (target) {
                            target.model = e.target.value || undefined;
                            target.reasoning_effort = undefined;
                          }
                        })
                      }
                    >
                      <option value="">跟随默认</option>
                      {activeNode.model && !nodeModels.some((m) => m.id === activeNode.model) && (
                        <option value={activeNode.model}>{activeNode.model}</option>
                      )}
                      {nodeModels.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.display_name} ({m.id})
                        </option>
                      ))}
                    </Select>
                  </Field>

                  {nodeEfforts.length > 0 && (
                    <Field label="思考等级">
                      <Select
                        value={activeNode.reasoning_effort ?? ""}
                        onChange={(e) =>
                          updateDoc((d) => {
                            const target = d.nodes.find((n) => n.id === activeNode.id);
                            if (target) target.reasoning_effort = e.target.value || undefined;
                          })
                        }
                      >
                        <option value="">跟随默认</option>
                        {nodeEfforts.map((eff) => (
                          <option key={eff} value={eff}>
                            {eff}
                          </option>
                        ))}
                      </Select>
                    </Field>
                  )}

                  <Field label="Skills">
                    <div className="zf-picker-grid">
                      {sharedSkills.map((sk) => {
                        const checked = (activeNode.skills ?? []).includes(sk.id);
                        return (
                          <button
                            key={sk.id}
                            type="button"
                            className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                            onClick={() =>
                              updateDoc((d) => {
                                const target = d.nodes.find((n) => n.id === activeNode.id);
                                if (target) target.skills = toggleArrayItem(target.skills, sk.id);
                              })
                            }
                          >
                            <span
                              style={{
                                width: 14,
                                height: 14,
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
                              {checked && <Check size={10} />}
                            </span>
                            <span style={{ display: "flex", flexDirection: "column", gap: 1, minWidth: 0 }}>
                              <strong style={{ fontSize: "var(--zf-text-xs)" }}>{sk.name}</strong>
                              <code className="zf-mono" style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}>
                                {sk.id}
                              </code>
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  </Field>

                  <Field label="MCP">
                    <div className="zf-picker-grid">
                      {sharedMcps.map((mcp) => {
                        const locked = mcp.id === "zeroflow-core";
                        const checked = locked || (activeNode.mcp ?? []).includes(mcp.id);
                        return (
                          <button
                            key={mcp.id}
                            type="button"
                            className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                            onClick={() => {
                              if (locked) return;
                              updateDoc((d) => {
                                const target = d.nodes.find((n) => n.id === activeNode.id);
                                if (target) target.mcp = toggleArrayItem(target.mcp, mcp.id);
                              });
                            }}
                          >
                            <span
                              style={{
                                width: 14,
                                height: 14,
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
                              {locked ? <Lock size={9} /> : checked ? <Check size={10} /> : null}
                            </span>
                            <span style={{ display: "flex", flexDirection: "column", gap: 1, minWidth: 0 }}>
                              <strong style={{ fontSize: "var(--zf-text-xs)" }}>{mcp.name}</strong>
                              <code className="zf-mono" style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}>
                                {mcp.id}
                              </code>
                            </span>
                          </button>
                        );
                      })}
                    </div>
                  </Field>

                  <Field label="CLI 工具">
                    <Input
                      value={(activeNode.cli ?? []).join(", ")}
                      placeholder="逗号分隔"
                      onChange={(e) =>
                        updateDoc((d) => {
                          const target = d.nodes.find((n) => n.id === activeNode.id);
                          if (target) target.cli = parseCommaCli(e.target.value);
                        })
                      }
                    />
                  </Field>

                  {activeNode.mode === "dynamic_dag" && (
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: 8,
                        fontSize: "var(--zf-text-xs)",
                        color: "var(--zf-text-secondary)",
                      }}
                    >
                      <input
                        type="checkbox"
                        checked={activeNode.constraints?.approve_plan_before_expand ?? false}
                        onChange={(e) =>
                          updateDoc((d) => {
                            const target = d.nodes.find((n) => n.id === activeNode.id);
                            if (target) {
                              target.constraints = target.constraints ?? {};
                              target.constraints.approve_plan_before_expand = e.target.checked;
                            }
                          })
                        }
                      />
                      展开前人工审批
                    </label>
                  )}

                  <div style={{ paddingTop: 6 }}>
                    <Button variant="danger" size="sm" onClick={() => deleteNode(activeNode.id)}>
                      <Trash2 size={14} /> 删除节点
                    </Button>
                  </div>
                </div>
              ) : (
                <EmptyState icon={<SlidersHorizontal size={18} />} title="选择画布节点" />
              )
            ) : inspectorTab === "shared" ? (
              doc ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <strong style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                    编排者 (Orchestrator)
                  </strong>

                  <Field label="Agent">
                    <Select
                      value={doc.orchestrator?.agent ?? ""}
                      onChange={(e) =>
                        updateDoc((d) => {
                          d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                          d.orchestrator.agent = e.target.value || "orchestrator";
                        })
                      }
                    >
                      {doc.orchestrator?.agent &&
                        !agents.some((a) => a.id === doc.orchestrator.agent) && (
                          <option value={doc.orchestrator.agent}>{doc.orchestrator.agent}</option>
                        )}
                      {agents.map((a) => (
                        <option key={a.id} value={a.id}>
                          {a.name} ({a.id})
                        </option>
                      ))}
                    </Select>
                  </Field>

                  <Field label="Runtime">
                    <Select
                      value={doc.orchestrator?.runtime ?? ""}
                      onChange={(e) =>
                        updateDoc((d) => {
                          d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                          d.orchestrator.runtime = e.target.value || undefined;
                          d.orchestrator.model = undefined;
                          d.orchestrator.reasoning_effort = undefined;
                        })
                      }
                    >
                      <option value="">跟随默认</option>
                      {runtimeConfigs.map((rt) => (
                        <option key={rt.runtime_id} value={rt.runtime_id}>
                          {rt.display_name} ({rt.runtime_id})
                        </option>
                      ))}
                    </Select>
                  </Field>

                  <Field label="模型">
                    <Select
                      value={doc.orchestrator?.model ?? ""}
                      disabled={!orchRt && !doc.orchestrator?.model}
                      onChange={(e) =>
                        updateDoc((d) => {
                          d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                          d.orchestrator.model = e.target.value || undefined;
                          d.orchestrator.reasoning_effort = undefined;
                        })
                      }
                    >
                      <option value="">跟随默认</option>
                      {doc.orchestrator?.model &&
                        !orchModels.some((m) => m.id === doc.orchestrator.model) && (
                          <option value={doc.orchestrator.model}>{doc.orchestrator.model}</option>
                        )}
                      {orchModels.map((m) => (
                        <option key={m.id} value={m.id}>
                          {m.display_name} ({m.id})
                        </option>
                      ))}
                    </Select>
                  </Field>

                  {orchEfforts.length > 0 && (
                    <Field label="思考等级">
                      <Select
                        value={doc.orchestrator?.reasoning_effort ?? ""}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.orchestrator = d.orchestrator ?? { agent: "orchestrator" };
                            d.orchestrator.reasoning_effort = e.target.value || undefined;
                          })
                        }
                      >
                        <option value="">跟随默认</option>
                        {orchEfforts.map((eff) => (
                          <option key={eff} value={eff}>
                            {eff}
                          </option>
                        ))}
                      </Select>
                    </Field>
                  )}

                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                      paddingTop: 10,
                      borderTop: "1px solid var(--zf-border-subtle)",
                    }}
                  >
                    <strong style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                      全局共享 (Shared)
                    </strong>

                    <Field label="Runtime">
                      <Select
                        value={doc.shared?.runtime ?? ""}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.shared = d.shared ?? {};
                            d.shared.runtime = e.target.value || undefined;
                            d.shared.model = undefined;
                            d.shared.reasoning_effort = undefined;
                          })
                        }
                      >
                        <option value="">跟随工作空间</option>
                        {runtimeConfigs.map((rt) => (
                          <option key={rt.runtime_id} value={rt.runtime_id}>
                            {rt.display_name} ({rt.runtime_id})
                          </option>
                        ))}
                      </Select>
                    </Field>

                    <Field label="模型">
                      <Select
                        value={doc.shared?.model ?? ""}
                        disabled={!sharedRt && !doc.shared?.model}
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.shared = d.shared ?? {};
                            d.shared.model = e.target.value || undefined;
                            d.shared.reasoning_effort = undefined;
                          })
                        }
                      >
                        <option value="">跟随默认</option>
                        {doc.shared?.model &&
                          !sharedModels.some((m) => m.id === doc.shared?.model) && (
                            <option value={doc.shared.model}>{doc.shared.model}</option>
                          )}
                        {sharedModels.map((m) => (
                          <option key={m.id} value={m.id}>
                            {m.display_name} ({m.id})
                          </option>
                        ))}
                      </Select>
                    </Field>

                    {sharedEfforts.length > 0 && (
                      <Field label="思考等级">
                        <Select
                          value={doc.shared?.reasoning_effort ?? ""}
                          onChange={(e) =>
                            updateDoc((d) => {
                              d.shared = d.shared ?? {};
                              d.shared.reasoning_effort = e.target.value || undefined;
                            })
                          }
                        >
                          <option value="">跟随默认</option>
                          {sharedEfforts.map((eff) => (
                            <option key={eff} value={eff}>
                              {eff}
                            </option>
                          ))}
                        </Select>
                      </Field>
                    )}

                    <Field label="Skills">
                      <div className="zf-picker-grid">
                        {sharedSkills.map((sk) => {
                          const checked = (doc.shared?.skills ?? []).includes(sk.id);
                          return (
                            <button
                              key={sk.id}
                              type="button"
                              className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                              onClick={() =>
                                updateDoc((d) => {
                                  d.shared = d.shared ?? {};
                                  d.shared.skills = toggleArrayItem(d.shared.skills, sk.id);
                                })
                              }
                            >
                              <span
                                style={{
                                  width: 14,
                                  height: 14,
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
                                {checked && <Check size={10} />}
                              </span>
                              <span style={{ display: "flex", flexDirection: "column", gap: 1, minWidth: 0 }}>
                                <strong style={{ fontSize: "var(--zf-text-xs)" }}>{sk.name}</strong>
                                <code className="zf-mono" style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}>
                                  {sk.id}
                                </code>
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </Field>

                    <Field label="MCP">
                      <div className="zf-picker-grid">
                        {sharedMcps.map((mcp) => {
                          const locked = mcp.id === "zeroflow-core";
                          const checked = locked || (doc.shared?.mcp ?? []).includes(mcp.id);
                          return (
                            <button
                              key={mcp.id}
                              type="button"
                              className={`zf-picker-card ${checked ? "is-checked" : ""}`.trim()}
                              onClick={() => {
                                if (locked) return;
                                updateDoc((d) => {
                                  d.shared = d.shared ?? {};
                                  d.shared.mcp = toggleArrayItem(d.shared.mcp, mcp.id);
                                });
                              }}
                            >
                              <span
                                style={{
                                  width: 14,
                                  height: 14,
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
                                {locked ? <Lock size={9} /> : checked ? <Check size={10} /> : null}
                              </span>
                              <span style={{ display: "flex", flexDirection: "column", gap: 1, minWidth: 0 }}>
                                <span style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                                  <strong style={{ fontSize: "var(--zf-text-xs)" }}>{mcp.name}</strong>
                                  <Badge variant="neutral" mono>
                                    {mcp.transport}
                                  </Badge>
                                </span>
                                <code className="zf-mono" style={{ fontSize: "10px", color: "var(--zf-text-muted)" }}>
                                  {mcp.id}
                                </code>
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </Field>

                    <Field label="CLI 工具">
                      <Input
                        value={(doc.shared?.cli ?? []).join(", ")}
                        placeholder="逗号分隔"
                        onChange={(e) =>
                          updateDoc((d) => {
                            d.shared = d.shared ?? {};
                            d.shared.cli = parseCommaCli(e.target.value);
                          })
                        }
                      />
                    </Field>
                  </div>
                </div>
              ) : (
                <EmptyState icon={<Layers size={18} />} title="YAML 语法错误" />
              )
            ) : (
              <Textarea
                className="zf-mono"
                style={{ flex: 1, minHeight: "100%", fontSize: 12 }}
                value={yamlText}
                onChange={(e) => {
                  setYamlText(e.target.value);
                  syncGraphFromYaml(e.target.value);
                }}
              />
            )}
          </PanelBody>
        </Panel>
      </div>
    </div>
  );
}
