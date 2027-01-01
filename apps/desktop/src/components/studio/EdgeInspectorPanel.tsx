import { ArrowRight, Trash2 } from "lucide-react";
import { Badge, Button, Field, Input, Select } from "../ui";
import {
  defaultOutputsForKind,
  inferNodeKind,
  normalizeOutputKind,
  type StudioEdgeData,
  type StudioNodeData,
} from "./studioModel";
import { StudioSection } from "./StudioSection";

interface Props {
  edge: StudioEdgeData;
  scopeNodes: StudioNodeData[];
  readOnly?: boolean;
  onMutateEdge: (fn: (edge: StudioEdgeData) => void) => void;
  onDeleteEdge: (edgeId: string) => void;
}

export function EdgeInspectorPanel({
  edge,
  scopeNodes,
  readOnly = false,
  onMutateEdge,
  onDeleteEdge,
}: Props) {
  const sourceNode = scopeNodes.find((n) => n.id === edge.source) ?? null;
  const targetNode = scopeNodes.find((n) => n.id === edge.target) ?? null;
  const sourceOutputs = sourceNode
    ? sourceNode.outputs && sourceNode.outputs.length > 0
      ? sourceNode.outputs
      : defaultOutputsForKind(inferNodeKind(sourceNode))
    : [];

  const candidateTargets = scopeNodes.filter(
    (n) => n.id !== edge.source && inferNodeKind(n) !== "start"
  );

  return (
    <div className="zf-studio-inspector-stack zf-inspector">
      <div className="zf-studio-inspector-head">
        <div className="zf-studio-inspector-head-left">
          <Badge variant="neutral">连线</Badge>
          <span className="zf-studio-edge-route">
            <span>{sourceNode?.name || edge.source}</span>
            <ArrowRight size={14} strokeWidth={1.5} style={{ color: "var(--zf-text-faint)", flexShrink: 0 }} />
            <span>{targetNode?.name || edge.target}</span>
          </span>
        </div>
        <code className="zf-mono zf-studio-id-chip" title={edge.id}>
          {edge.id}
        </code>
      </div>

      <StudioSection title="连线属性" collapsible={false}>
        {sourceOutputs.length > 0 && (
          <Field label="起点出口">
            <Select
              value={edge.source_output || "next"}
              disabled={readOnly}
              onChange={(e) => {
                const val = e.target.value;
                onMutateEdge((draft) => {
                  draft.source_output = val;
                });
              }}
            >
              {sourceOutputs.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label || p.id} ·{" "}
                  {normalizeOutputKind(p.kind) === "error" ? "异常回退" : "常规流转"}
                </option>
              ))}
            </Select>
          </Field>
        )}

        <Field label="目标节点">
          <Select
            value={edge.target}
            disabled={readOnly}
            onChange={(e) => {
              const val = e.target.value;
              onMutateEdge((draft) => {
                draft.target = val;
              });
            }}
          >
            {candidateTargets.map((n) => (
              <option key={n.id} value={n.id}>
                {n.name} · {n.id}
              </option>
            ))}
          </Select>
        </Field>

        <Field label="标签">
          <Input
            value={edge.label ?? ""}
            disabled={readOnly}
            placeholder="例如：退回返工（留空不显示）"
            onChange={(e) => {
              const raw = e.target.value;
              onMutateEdge((draft) => {
                draft.label = raw.trim() ? raw : undefined;
              });
            }}
          />
        </Field>
      </StudioSection>

      {!readOnly && (
        <div className="zf-studio-danger-bar">
          <Button variant="danger" size="sm" onClick={() => onDeleteEdge(edge.id)}>
            <Trash2 size={14} strokeWidth={1.5} /> 删除连线
          </Button>
        </div>
      )}
    </div>
  );
}
