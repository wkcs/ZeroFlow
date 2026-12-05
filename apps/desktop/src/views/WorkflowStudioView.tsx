import { useCallback, useEffect, useRef, useState } from "react";
import {
  Background,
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
import "@xyflow/react/dist/style.css";
import yaml from "js-yaml";
import { Check, LayoutGrid, Plus, Trash2, Upload } from "lucide-react";
import { api } from "../api";
import type { MarketEntry, WorkflowValidationResult } from "../types";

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
  orchestrator: { agent: string; runtime?: string; model?: string };
  shared?: { runtime?: string; model?: string; skills?: string[]; hooks?: string[] };
  nodes: StudioNodeData[];
}

const DEFAULT_STUDIO_YAML = `schema: zeroflow/v1
id: custom-delivery
name: 自定义动态交付流
version: 1.0.0
description: 通过图形编排器创建的工作流
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: zero
  model: zero/deterministic-v1
shared:
  runtime: zero
  model: zero/deterministic-v1
  skills: [zf-artifact-protocol, zf-approval-protocol]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: builtins/agents/analyst.md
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
    agent: builtins/agents/planner.md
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
          agent: builtins/agents/developer.md
          runtime: codex
`;

interface Props {
  marketEntries: MarketEntry[];
  onPublished: () => Promise<void>;
}

export function WorkflowStudioView({ marketEntries, onPublished }: Props) {
  const [yamlText, setYamlText] = useState(DEFAULT_STUDIO_YAML);
  const [nodes, setNodes, onNodesChange] = useNodesState<Node>([]);
  const [edges, setEdges, onEdgesChange] = useEdgesState<Edge>([]);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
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
    (changes: NodeChange<Node>[]) => {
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
        const rfNodes: Node[] = doc.nodes.map((n, idx) => {
          const saved = explicitPositions?.[n.id] ?? positionsRef.current[n.id];
          const pos = saved ?? { x: 60 + idx * 240, y: 120 + (idx % 2) * 40 };
          positionsRef.current[n.id] = pos;
          return {
            id: n.id,
            position: pos,
            data: {
              label: `${String(n.order).padStart(2, "0")}-${n.name}${
                n.mode === "dynamic_dag" ? " [动态DAG]" : ""
              }`,
            },
            style: {
              background: n.mode === "dynamic_dag" ? "#1e1b4b" : "#161c2c",
              color: "#e6edf7",
              border:
                n.mode === "dynamic_dag" ? "2px dashed #a855f7" : "1px solid #4f8cff",
              borderRadius: 8,
              padding: 10,
              minWidth: 165,
              fontSize: 12.5,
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
        // 用户编辑中间态语法错误时不覆盖画布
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
      nextPositions[n.id] = { x: 60 + col * 250, y: 80 + row * 120 };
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
    setStatusMsg(`已从市场载入 ${id}@${version}（含保存的节点布局）`);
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
  };

  useEffect(() => {
    syncGraphFromYaml(yamlText);
  }, []);

  const updateDoc = (mutator: (doc: StudioWorkflowDoc) => void) => {
    const doc = parseDoc();
    if (!doc) return;
    mutator(doc);
    const nextYaml = yaml.dump(doc, { lineWidth: 100 });
    setYamlText(nextYaml);
    syncGraphFromYaml(nextYaml);
  };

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
              name: "新动态任务容器",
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
                steps: [{ id: "implement", order: 1, name: "执行步", runtime: "zero" }],
              },
            }
          : {
              id,
              order,
              name: `新节点 ${order}`,
              agent: "builtins/agents/developer.md",
              runtime: "zero",
            };
      doc.nodes.push(newNode);
      setSelectedNodeId(id);
    });
  };

  const handleValidate = async () => {
    const res = await api.validateWorkflowYaml(yamlText);
    setValidation(res);
  };

  const handlePublish = async () => {
    const doc = parseDoc();
    if (!doc) {
      setStatusMsg("YAML 语法不合法，无法发布");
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
    setStatusMsg(`已成功打包为 .zfw 并发布到工作流市场：${entry.id}@${entry.version}`);
  };

  const doc = parseDoc();
  const activeNode = doc?.nodes.find((n) => n.id === selectedNodeId) ?? null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 10, height: "100%" }}>
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
        <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
          <button className="btn" onClick={() => addNode("standard")}>
            <Plus size={14} /> 添加标准节点
          </button>
          <button className="btn" onClick={() => addNode("dynamic_dag")}>
            <Plus size={14} /> 添加 dynamic_dag 容器
          </button>
          <button className="btn" onClick={autoTopologicalLayout}>
            <LayoutGrid size={14} /> 自动拓扑布局
          </button>
          <select
            className="select"
            style={{ width: 200 }}
            value={loadEntryKey}
            onChange={(e) => void handleLoadFromMarket(e.target.value)}
          >
            <option value="">从市场载入模板...</option>
            {marketEntries.map((m) => (
              <option key={`${m.id}@${m.version}`} value={`${m.id}@${m.version}`}>
                {m.name} ({m.id}@{m.version})
              </option>
            ))}
          </select>
        </div>
        <div style={{ display: "flex", gap: 8 }}>
          <button className="btn" onClick={handleValidate}>
            <Check size={14} /> 静态校验
          </button>
          <button className="btn btn-primary" onClick={handlePublish}>
            <Upload size={14} /> 打包发布至市场
          </button>
        </div>
      </div>

      {validation && (
        <div
          className="card"
          style={{
            padding: "6px 12px",
            fontSize: 12,
            borderColor: validation.valid ? "var(--ok)" : "var(--err)",
          }}
        >
          {validation.valid
            ? `校验通过：${validation.id}@${validation.version}（共 ${validation.node_count} 个顶层节点）`
            : `校验错误：${validation.error}`}
        </div>
      )}
      {statusMsg && (
        <div className="card" style={{ padding: "6px 12px", fontSize: 12, borderColor: "var(--accent)" }}>
          {statusMsg}
        </div>
      )}

      <div style={{ display: "grid", gridTemplateColumns: "1fr 420px", gap: 12, flex: 1, minHeight: 0 }}>
        <div className="panel-col">
          <ReactFlow
            nodes={nodes}
            edges={edges}
            onNodesChange={handleNodesChange}
            onEdgesChange={onEdgesChange}
            onConnect={onConnect}
            onNodeClick={(_, n) => setSelectedNodeId(n.id)}
            fitView
          >
            <Background />
            <Controls />
          </ReactFlow>
        </div>

        <div className="panel-col">
          <div className="panel-header">
            <span>{activeNode ? `节点属性: ${activeNode.id}` : "YAML 双向同步源码"}</span>
            {activeNode && (
              <button className="btn" style={{ padding: "3px 8px", fontSize: 11 }} onClick={() => setSelectedNodeId(null)}>
                查看完整 YAML
              </button>
            )}
          </div>
          <div className="panel-body">
            {activeNode ? (
              <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div>
                  <div className="nav-section-title">节点名称</div>
                  <input
                    className="input"
                    value={activeNode.name}
                    onChange={(e) =>
                      updateDoc((d) => {
                        const target = d.nodes.find((n) => n.id === activeNode.id);
                        if (target) target.name = e.target.value;
                      })
                    }
                  />
                </div>
                <div>
                  <div className="nav-section-title">绑定 Agent (`agent.md`)</div>
                  <input
                    className="input"
                    value={activeNode.agent ?? ""}
                    onChange={(e) =>
                      updateDoc((d) => {
                        const target = d.nodes.find((n) => n.id === activeNode.id);
                        if (target) target.agent = e.target.value || undefined;
                      })
                    }
                  />
                </div>
                <div>
                  <div className="nav-section-title">Runtime 覆写</div>
                  <select
                    className="select"
                    value={activeNode.runtime ?? ""}
                    onChange={(e) =>
                      updateDoc((d) => {
                        const target = d.nodes.find((n) => n.id === activeNode.id);
                        if (target) target.runtime = e.target.value || undefined;
                      })
                    }
                  >
                    <option value="">继承工作流默认</option>
                    <option value="zero">zero (内置)</option>
                    <option value="claude-code">claude-code</option>
                    <option value="codex">codex</option>
                    <option value="opencode">opencode</option>
                    <option value="cursor">cursor</option>
                  </select>
                </div>
                {activeNode.mode === "dynamic_dag" && (
                  <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: 12.5 }}>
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
                    动态展开前需人类在审批面板确认 Plan DAG
                  </label>
                )}
                <button
                  className="btn btn-danger"
                  style={{ marginTop: 8 }}
                  onClick={() => deleteNode(activeNode.id)}
                >
                  <Trash2 size={14} /> 删除此节点
                </button>
              </div>
            ) : (
              <textarea
                className="textarea"
                style={{ flex: 1, fontFamily: "monospace", fontSize: 12, minHeight: "100%" }}
                value={yamlText}
                onChange={(e) => {
                  setYamlText(e.target.value);
                  syncGraphFromYaml(e.target.value);
                }}
              />
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
