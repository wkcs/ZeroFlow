import { useMemo, useState } from "react";
import yaml from "js-yaml";
import {
  AlertTriangle,
  ArrowRight,
  Check,
  Code2,
  Cpu,
  GitCompare,
  Minus,
  Plus,
  RefreshCw,
  Sparkles,
  Wand2,
  X,
} from "lucide-react";
import { api } from "../../api";
import { Badge, Button, Select, Textarea, toast } from "../ui";
import type { RuntimeView, StudioCopilotResult } from "../../types";
import type { StudioEdgeData, StudioNodeData, StudioWorkflowDoc } from "./studioModel";

interface Props {
  open: boolean;
  currentYaml: string;
  runtimeConfigs: RuntimeView[];
  onClose: () => void;
  onApplyYaml: (nextYaml: string, mode: "mutate" | "replace") => void;
}

interface NodeDiffItem {
  id: string;
  name: string;
  kind: "added" | "removed" | "modified";
  details: string[];
}

interface EdgeDiffItem {
  key: string;
  source: string;
  target: string;
  output: string;
  kind: "added" | "removed";
}

interface GraphDiffSummary {
  nodes: NodeDiffItem[];
  edges: EdgeDiffItem[];
  metaChanges: string[];
  addedCount: number;
  modifiedCount: number;
  removedCount: number;
}

const QUICK_PROMPTS: { label: string; prompt: string; mode: "mutate" | "fresh" }[] = [
  {
    label: "安全边界审计 + 门禁",
    prompt: "在交付前新增安全边界审计与合规门禁节点，要求强制人工评审通过后才可结束",
    mode: "mutate",
  },
  {
    label: "开发节点升级动态并行",
    prompt: "将核心开发实现节点升级为动态并行裂化，开启 Worktree 隔离与 PlanGate 审批",
    mode: "mutate",
  },
  {
    label: "开启过夜无人值守自愈",
    prompt: "开启无人值守过夜自愈策略，支持自动退避重试、备用模型降级与阻塞外部告警",
    mode: "mutate",
  },
  {
    label: "性能压测 + 灰度发布",
    prompt: "补充自动化测试验收、性能压测基准验证与灰度发布回滚校验节点",
    mode: "mutate",
  },
  {
    label: "从零生成微服务交付流",
    prompt: "从零生成微服务工程交付流，包含技术方案设计、并发实现、安全边界审计、自动化测试与灰度发布",
    mode: "fresh",
  },
];

function safeParseDoc(raw: string): StudioWorkflowDoc | null {
  try {
    const parsed = yaml.load(raw) as StudioWorkflowDoc | null;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

function computeVisualGraphDiff(
  beforeYaml: string | null,
  afterYaml: string
): GraphDiffSummary | null {
  const afterDoc = safeParseDoc(afterYaml);
  if (!afterDoc) return null;
  const beforeDoc = beforeYaml ? safeParseDoc(beforeYaml) : null;

  const beforeNodes = new Map<string, StudioNodeData>(
    (beforeDoc?.nodes ?? []).map((n) => [n.id, n])
  );
  const afterNodes = new Map<string, StudioNodeData>(
    (afterDoc.nodes ?? []).map((n) => [n.id, n])
  );

  const nodeDiffs: NodeDiffItem[] = [];
  for (const [id, n] of afterNodes.entries()) {
    const prev = beforeNodes.get(id);
    if (!prev) {
      const details: string[] = [];
      if (n.dynamic) details.push("dynamic: true");
      if (n.review_gate) details.push("含人工评审门禁");
      if (n.worktree && n.worktree !== "none" && n.worktree !== "inherit") {
        details.push(`worktree: ${n.worktree}`);
      }
      if (n.artifacts?.length) {
        details.push(`${n.artifacts.length} 个交付件`);
      }
      nodeDiffs.push({ id, name: n.name || id, kind: "added", details });
    } else {
      const details: string[] = [];
      if ((prev.name || "") !== (n.name || "")) {
        details.push(`名称: ${prev.name} → ${n.name}`);
      }
      if (Boolean(prev.dynamic) !== Boolean(n.dynamic)) {
        details.push(`动态裂化: ${prev.dynamic ? "开" : "关"} → ${n.dynamic ? "开" : "关"}`);
      }
      if (Boolean(prev.review_gate) !== Boolean(n.review_gate)) {
        details.push(`人工门禁: ${prev.review_gate ? "开" : "关"} → ${n.review_gate ? "开" : "关"}`);
      }
      if ((prev.agent || "") !== (n.agent || "")) {
        details.push(`Agent: ${prev.agent || "继承"} → ${n.agent || "继承"}`);
      }
      if ((prev.runtime || "") !== (n.runtime || "")) {
        details.push(`Runtime: ${prev.runtime || "继承"} → ${n.runtime || "继承"}`);
      }
      if ((prev.model || "") !== (n.model || "")) {
        details.push(`Model: ${prev.model || "继承"} → ${n.model || "继承"}`);
      }
      if ((prev.worktree || "inherit") !== (n.worktree || "inherit")) {
        details.push(`Worktree: ${prev.worktree || "inherit"} → ${n.worktree || "inherit"}`);
      }
      if (details.length > 0) {
        nodeDiffs.push({ id, name: n.name || id, kind: "modified", details });
      }
    }
  }

  for (const [id, prev] of beforeNodes.entries()) {
    if (!afterNodes.has(id)) {
      nodeDiffs.push({
        id,
        name: prev.name || id,
        kind: "removed",
        details: ["从当前工作流拓扑中移除并自动桥接上下游"],
      });
    }
  }

  const edgeKey = (e: StudioEdgeData) => `${e.source}:${e.source_output || "next"}->${e.target}`;
  const beforeEdges = new Map<string, StudioEdgeData>(
    (beforeDoc?.edges ?? []).map((e) => [edgeKey(e), e])
  );
  const afterEdges = new Map<string, StudioEdgeData>(
    (afterDoc.edges ?? []).map((e) => [edgeKey(e), e])
  );

  const edgeDiffs: EdgeDiffItem[] = [];
  for (const [k, e] of afterEdges.entries()) {
    if (!beforeEdges.has(k)) {
      edgeDiffs.push({
        key: k,
        source: e.source,
        target: e.target,
        output: e.source_output || "next",
        kind: "added",
      });
    }
  }
  for (const [k, e] of beforeEdges.entries()) {
    if (!afterEdges.has(k)) {
      edgeDiffs.push({
        key: k,
        source: e.source,
        target: e.target,
        output: e.source_output || "next",
        kind: "removed",
      });
    }
  }

  const metaChanges: string[] = [];
  const beforeObj = beforeDoc as unknown as Record<string, unknown> | null;
  const afterObj = afterDoc as unknown as Record<string, unknown>;
  const beforeProfile = String(beforeObj?.autonomy_profile ?? "standard");
  const afterProfile = String(afterObj?.autonomy_profile ?? "standard");
  if (beforeDoc && beforeProfile !== afterProfile) {
    metaChanges.push(`介入档位：${beforeProfile} → ${afterProfile}`);
  } else if (!beforeDoc && afterProfile !== "standard") {
    metaChanges.push(`介入档位：${afterProfile}`);
  }

  const afterRes = afterObj?.resilience as Record<string, unknown> | undefined;
  const beforeRes = beforeObj?.resilience as Record<string, unknown> | undefined;
  if (
    afterRes &&
    JSON.stringify(beforeRes ?? {}) !== JSON.stringify(afterRes ?? {})
  ) {
    metaChanges.push(
      `容错自愈：重试 ${String(afterRes.max_auto_retries ?? 0)} 次 · 失活 ${String(
        afterRes.stall_timeout_secs ?? 300
      )}s`
    );
  }

  return {
    nodes: nodeDiffs,
    edges: edgeDiffs,
    metaChanges,
    addedCount: nodeDiffs.filter((n) => n.kind === "added").length,
    modifiedCount: nodeDiffs.filter((n) => n.kind === "modified").length,
    removedCount: nodeDiffs.filter((n) => n.kind === "removed").length,
  };
}

export function StudioCopilotDrawer({
  open,
  currentYaml,
  runtimeConfigs,
  onClose,
  onApplyYaml,
}: Props) {
  const [instruction, setInstruction] = useState("");
  const [mode, setMode] = useState<"mutate" | "fresh">("mutate");
  const [preferLlm, setPreferLlm] = useState(false);
  const readyRuntimes = useMemo(
    () => runtimeConfigs.filter((r) => r.enabled && r.status === "ready"),
    [runtimeConfigs]
  );
  const [selectedRuntime, setSelectedRuntime] = useState<string>(
    readyRuntimes[0]?.runtime_id ?? ""
  );
  const [generating, setGenerating] = useState(false);
  const [result, setResult] = useState<StudioCopilotResult | null>(null);
  const [showYamlPreview, setShowYamlPreview] = useState(false);

  const graphDiff = useMemo(() => {
    if (!result) return null;
    return computeVisualGraphDiff(mode === "mutate" ? currentYaml : null, result.proposed_yaml);
  }, [currentYaml, mode, result]);

  if (!open) return null;

  const handleGenerate = async (overridePrompt?: string, overrideMode?: "mutate" | "fresh") => {
    const promptText = (overridePrompt ?? instruction).trim();
    const targetMode = overrideMode ?? mode;
    if (!promptText) {
      toast.warn("请输入编排指令或点击下方工程模板快捷词");
      return;
    }
    setGenerating(true);
    try {
      const res = await api.studioCopilotGenerate({
        instruction: promptText,
        current_yaml: targetMode === "mutate" ? currentYaml : null,
        runtime_id: preferLlm && selectedRuntime ? selectedRuntime : null,
        prefer_llm: preferLlm,
      });
      setResult(res);
      toast.ok("已生成工作流图变更提案，请预览 Diff 后应用");
    } catch (e) {
      toast.err(`AI 编排提案生成失败：${String(e)}`);
    } finally {
      setGenerating(false);
    }
  };

  const handleApply = () => {
    if (!result) return;
    onApplyYaml(result.proposed_yaml, mode === "fresh" ? "replace" : "mutate");
    toast.ok("已应用 AI 编排变更到画布（可随时 Ctrl+Z 一键撤销）");
    setResult(null);
    onClose();
  };

  return (
    <div className="zf-copilot-drawer" role="region" aria-label="Studio AI 编排副驾">
      <div className="zf-copilot-head">
        <div className="zf-copilot-title-row">
          <Sparkles size={15} style={{ color: "var(--zf-dynamic)" }} />
          <strong>AI 编排副驾 · Visual Graph Diff</strong>
          <Badge variant="dynamic">v4.0</Badge>
        </div>
        <Button variant="ghost" size="icon" aria-label="关闭 AI 编排副驾" onClick={onClose}>
          <X size={14} />
        </Button>
      </div>

      <div className="zf-copilot-body">
        <div className="zf-copilot-mode-bar">
          <div className="zf-copilot-mode-pills">
            <button
              type="button"
              className={`zf-copilot-mode-pill ${mode === "mutate" ? "is-active" : ""}`.trim()}
              onClick={() => setMode("mutate")}
            >
              增量演化当前图
            </button>
            <button
              type="button"
              className={`zf-copilot-mode-pill ${mode === "fresh" ? "is-active" : ""}`.trim()}
              onClick={() => setMode("fresh")}
            >
              从零生成新工作流
            </button>
          </div>

          <label className="zf-copilot-llm-toggle" title="关闭时使用瞬时确定性工程编排引擎，100% 离线可用">
            <input
              type="checkbox"
              checked={preferLlm}
              onChange={(e) => setPreferLlm(e.target.checked)}
            />
            <Cpu size={12} />
            <span>优先本地 LLM</span>
          </label>
        </div>

        {preferLlm && (
          <div className="zf-copilot-runtime-row">
            <span className="zf-copilot-hint">推理 Runtime：</span>
            <Select
              value={selectedRuntime}
              onChange={(e) => setSelectedRuntime(e.target.value)}
            >
              <option value="">自动选择就绪 CLI（Claude / Codex）</option>
              {readyRuntimes.map((rt) => (
                <option key={rt.runtime_id} value={rt.runtime_id}>
                  {rt.display_name} ({rt.runtime_id})
                </option>
              ))}
            </Select>
          </div>
        )}

        <div className="zf-copilot-chips">
          {QUICK_PROMPTS.map((qp) => (
            <button
              key={qp.label}
              type="button"
              className="zf-copilot-chip"
              onClick={() => {
                setInstruction(qp.prompt);
                setMode(qp.mode);
              }}
            >
              <Wand2 size={11} />
              <span>{qp.label}</span>
            </button>
          ))}
        </div>

        <Textarea
          rows={3}
          placeholder="用自然语言描述你想对工作流做的调整，例如：「在代码实现后新增安全边界审计与人工门禁，并把开发节点升级为动态并行裂化」..."
          value={instruction}
          onChange={(e) => setInstruction(e.target.value)}
          onKeyDown={(e) => {
            if ((e.ctrlKey || e.metaKey) && e.key === "Enter") {
              e.preventDefault();
              void handleGenerate();
            }
          }}
        />

        <div className="zf-copilot-action-row">
          <span className="zf-copilot-hint">Ctrl+Enter 快速生成 · 所有提案均经过静态 DAG 校验</span>
          <Button
            variant="primary"
            size="sm"
            disabled={generating || !instruction.trim()}
            onClick={() => void handleGenerate()}
          >
            {generating ? <RefreshCw size={13} className="zf-spin" /> : <Sparkles size={13} />}
            {generating ? "推演编排中..." : "生成图 Diff 提案"}
          </Button>
        </div>

        {result && graphDiff && (
          <div className="zf-copilot-diff-card">
            <div className="zf-copilot-diff-header">
              <div className="zf-copilot-diff-title">
                <GitCompare size={14} style={{ color: "var(--zf-accent)" }} />
                <span>可视化拓扑 Diff 预览</span>
                <Badge variant="neutral">{result.engine_used}</Badge>
              </div>
              <div className="zf-copilot-diff-badges">
                {graphDiff.addedCount > 0 && (
                  <Badge variant="ok">+{graphDiff.addedCount} 节点</Badge>
                )}
                {graphDiff.modifiedCount > 0 && (
                  <Badge variant="warn">~{graphDiff.modifiedCount} 修改</Badge>
                )}
                {graphDiff.removedCount > 0 && (
                  <Badge variant="err">-{graphDiff.removedCount} 删除</Badge>
                )}
                {graphDiff.edges.length > 0 && (
                  <Badge variant="info">{graphDiff.edges.length} 边变更</Badge>
                )}
              </div>
            </div>

            <div className="zf-copilot-diff-summary">{result.summary}</div>

            {result.warnings.length > 0 && (
              <div className="zf-copilot-warnings">
                {result.warnings.map((w, i) => (
                  <div key={i} className="zf-copilot-warning-item">
                    <AlertTriangle size={12} />
                    <span>{w}</span>
                  </div>
                ))}
              </div>
            )}

            {graphDiff.metaChanges.length > 0 && (
              <div className="zf-copilot-meta-diffs">
                {graphDiff.metaChanges.map((m, i) => (
                  <div key={i} className="zf-copilot-meta-pill">
                    <Sparkles size={11} />
                    <span>{m}</span>
                  </div>
                ))}
              </div>
            )}

            {graphDiff.nodes.length > 0 && (
              <div className="zf-copilot-diff-list">
                {graphDiff.nodes.map((nd) => (
                  <div key={`${nd.kind}-${nd.id}`} className={`zf-copilot-diff-node is-${nd.kind}`}>
                    <div className="zf-copilot-diff-node-head">
                      <span className="zf-copilot-diff-op">
                        {nd.kind === "added" ? (
                          <Plus size={12} />
                        ) : nd.kind === "removed" ? (
                          <Minus size={12} />
                        ) : (
                          <span>~</span>
                        )}
                      </span>
                      <strong>{nd.name}</strong>
                      <code className="zf-mono zf-studio-id-chip">{nd.id}</code>
                    </div>
                    {nd.details.length > 0 && (
                      <div className="zf-copilot-diff-node-details">
                        {nd.details.map((d, idx) => (
                          <span key={idx} className="zf-copilot-detail-tag">
                            {d}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                ))}
              </div>
            )}

            {graphDiff.edges.length > 0 && (
              <div className="zf-copilot-edge-diffs">
                {graphDiff.edges.map((ed) => (
                  <div key={`${ed.kind}-${ed.key}`} className={`zf-copilot-edge-item is-${ed.kind}`}>
                    <span className="zf-copilot-edge-sign">{ed.kind === "added" ? "+" : "-"}</span>
                    <code className="zf-mono">{ed.source}</code>
                    <ArrowRight size={11} />
                    <code className="zf-mono">{ed.target}</code>
                    {ed.output !== "next" && <Badge variant="neutral">{ed.output}</Badge>}
                  </div>
                ))}
              </div>
            )}

            <div className="zf-copilot-yaml-toggle-row">
              <Button
                variant="ghost"
                size="xs"
                onClick={() => setShowYamlPreview((v) => !v)}
              >
                <Code2 size={12} />
                {showYamlPreview ? "收起生成 YAML" : "展开查看完整 YAML"}
              </Button>
            </div>

            {showYamlPreview && (
              <pre className="zf-copilot-yaml-pre zf-mono">{result.proposed_yaml}</pre>
            )}

            <div className="zf-copilot-diff-footer">
              <Button variant="ghost" size="sm" onClick={() => setResult(null)}>
                丢弃提案
              </Button>
              <Button variant="primary" size="sm" onClick={handleApply}>
                <Check size={14} /> 应用到画布 (支持 Ctrl+Z)
              </Button>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
