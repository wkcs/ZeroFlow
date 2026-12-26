import { ArrowRight, GitBranch, Trash2 } from "lucide-react";
import { Badge, Button, Field, Input, Select } from "../ui";
import {
  defaultOutputsForKind,
  inferNodeKind,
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
    <div className="zf-studio-inspector-stack">
      <div className="zf-studio-inspector-head">
        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
          <Badge variant="neutral">
            <GitBranch size={10} /> 连线
          </Badge>
          <span className="zf-studio-edge-route">
            <span>{sourceNode?.name || edge.source}</span>
            <ArrowRight size={11} style={{ color: "var(--zf-text-faint)" }} />
            <span>{targetNode?.name || edge.target}</span>
          </span>
        </div>
        <code className="zf-mono zf-studio-id-chip">{edge.id}</code>
      </div>

      <fieldset
        disabled={readOnly}
        style={{ border: "none", padding: 0, margin: 0, minWidth: 0, display: "flex", flexDirection: "column", gap: 10 }}
      >
      <StudioSection title="连线属性" icon={<GitBranch size={12} />} defaultOpen>
        {sourceOutputs.length > 0 && (
          <Field label="起点出口 (source_output)">
            <Select
              value={edge.source_output || "next"}
              onChange={(e) => {
                const val = e.target.value;
                onMutateEdge((draft) => {
                  draft.source_output = val;
                });
              }}
            >
              {sourceOutputs.map((p) => (
                <option key={p.id} value={p.id}>
                  {p.label || p.id} ({p.id} · {p.kind})
                </option>
              ))}
            </Select>
          </Field>
        )}

        <Field label="目标节点 (target)">
          <Select
            value={edge.target}
            onChange={(e) => {
              const val = e.target.value;
              onMutateEdge((draft) => {
                draft.target = val;
              });
            }}
          >
            {candidateTargets.map((n) => (
              <option key={n.id} value={n.id}>
                {n.name} ({n.id})
              </option>
            ))}
          </Select>
        </Field>

        <Field label="连线标签 (label)" hint="留空则不在画布上显示">
          <Input
            value={edge.label ?? ""}
            placeholder="例如：退回返工 / 验收通过"
            onChange={(e) => {
              const raw = e.target.value;
              onMutateEdge((draft) => {
                draft.label = raw.trim() ? raw : undefined;
              });
            }}
          />
        </Field>
      </StudioSection>
      </fieldset>

      {!readOnly && (
        <div className="zf-studio-danger-bar">
          <Button variant="danger" size="sm" onClick={() => onDeleteEdge(edge.id)}>
            <Trash2 size={13} /> 删除连线
          </Button>
        </div>
      )}
    </div>
  );
}
