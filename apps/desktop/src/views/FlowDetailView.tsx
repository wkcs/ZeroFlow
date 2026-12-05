import { useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  Bot,
  FileCode2,
  GitBranch,
  Play,
  RotateCcw,
  Send,
  ShieldAlert,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import type { FlowDetail, TranscriptItemRecord } from "../types";

interface AgentStreamDeltaPayload {
  flow_id: string;
  node_key: string;
  step_key: string | null;
  role: string;
  runtime_id: string;
  content: string;
}

interface Props {
  workspaceId: string;
  flowId: string;
  onBack: () => void;
  onOpenApprovals: () => void;
}

export function FlowDetailView({ workspaceId, flowId, onBack, onOpenApprovals }: Props) {
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [orchMessages, setOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [subMessages, setSubMessages] = useState<TranscriptItemRecord[]>([]);
  const [liveBuffer, setLiveBuffer] = useState<string>("");
  const [runtimeChoice, setRuntimeChoice] = useState<string>("zero");
  const [rightTab, setRightTab] = useState<"subagent" | "artifacts" | "docs">("subagent");
  const [chatInput, setChatInput] = useState("");
  const [diffText, setDiffText] = useState<string | null>(null);
  const [busyMsg, setBusyMsg] = useState<string | null>(null);

  const pendingDeltasRef = useRef<AgentStreamDeltaPayload[]>([]);
  const rafScheduledRef = useRef(false);

  const loadAll = async () => {
    const d = await api.getFlowDetail(workspaceId, flowId);
    setDetail(d);
    if (!selectedNode && d.nodes[0]) {
      setSelectedNode(d.nodes[0].node_key);
    }
    const orch = await api.listTranscripts(flowId, "orchestrator");
    setOrchMessages(orch);
  };

  useEffect(() => {
    void loadAll();
    let active = true;
    const cleanups: Array<() => void> = [];
    void subscribeTauriEvent<string>("zeroflow://flow-updated", (fid) => {
      if (active && fid === flowId) {
        void loadAll();
      }
    }).then((fn) => cleanups.push(fn));

    void subscribeTauriEvent<AgentStreamDeltaPayload>("zeroflow://agent-delta", (delta) => {
      if (!active || delta.flow_id !== flowId) return;
      pendingDeltasRef.current.push(delta);
      if (!rafScheduledRef.current) {
        rafScheduledRef.current = true;
        requestAnimationFrame(() => {
          rafScheduledRef.current = false;
          const batch = pendingDeltasRef.current.splice(0);
          if (batch.length === 0) return;
          const appended = batch
            .map((d) => `[${d.node_key}${d.step_key ? `/${d.step_key}` : ""} | ${d.role}] ${d.content}`)
            .join("\n");
          setLiveBuffer((prev) => `${prev ? `${prev}\n` : ""}${appended}`.slice(-12000));
        });
      }
    }).then((fn) => cleanups.push(fn));

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [workspaceId, flowId]);

  useEffect(() => {
    if (!selectedNode) return;
    void api.listTranscripts(flowId, "subagent", selectedNode).then(setSubMessages);
  }, [flowId, selectedNode, detail?.flow.updated_at]);

  const handleSendChat = async () => {
    if (!chatInput.trim()) return;
    const msg = chatInput.trim();
    setChatInput("");
    await api.chatOrchestrator(workspaceId, flowId, msg);
    await loadAll();
  };

  const handleRunNode = async (nodeKey: string) => {
    const rtOverride = runtimeChoice || undefined;
    setLiveBuffer("");
    setBusyMsg(`正在通过 ${rtOverride ?? "工作流默认"} Runtime 执行 ${nodeKey}...`);
    try {
      await api.executeNodeWithRuntime(
        workspaceId,
        flowId,
        nodeKey,
        `执行节点 ${nodeKey} 任务`,
        rtOverride
      );
      await loadAll();
    } catch (e) {
      setBusyMsg(`执行反馈: ${String(e)}`);
      await loadAll();
      return;
    }
    setBusyMsg(null);
  };

  const handleRunStep = async (stepKey: string) => {
    const rtOverride = runtimeChoice || undefined;
    setLiveBuffer("");
    setBusyMsg(`正在通过 ${rtOverride ?? "工作流默认"} Runtime 执行 Step ${stepKey}...`);
    try {
      await api.executeStepWithRuntime(
        workspaceId,
        flowId,
        stepKey,
        `执行 Step ${stepKey} 任务`,
        rtOverride
      );
      await loadAll();
    } catch (e) {
      setBusyMsg(`Step 执行反馈: ${String(e)}`);
      await loadAll();
      return;
    }
    setBusyMsg(null);
  };

  const handleExpandDynamic = async (containerKey: string) => {
    setBusyMsg(`正在展开动态节点 ${containerKey}...`);
    try {
      await api.expandDynamicNode(workspaceId, flowId, containerKey);
      await loadAll();
      setBusyMsg(null);
    } catch (e) {
      setBusyMsg(`展开失败: ${String(e)}`);
    }
  };

  const handleRework = async (nodeKey: string) => {
    await api.triggerRework(workspaceId, flowId, nodeKey, "工作台手动触发定向返工");
    await loadAll();
  };

  const handleRecover = async () => {
    const rec = await api.recoverFlow(workspaceId, flowId);
    setBusyMsg(`崩溃恢复扫描完成，中断步: ${rec.interrupted_steps.join(", ") || "无"}`);
    await loadAll();
  };

  if (!detail) {
    return <div style={{ color: "var(--text-muted)" }}>加载工作流详情中...</div>;
  }

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 10, height: "100%" }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          <button className="btn" onClick={onBack}>
            <ArrowLeft size={14} /> 返回看板
          </button>
          <strong style={{ fontSize: 15 }}>{detail.flow.workflow_name}</strong>
          <span className="badge">{detail.flow.flow_id}</span>
          <span className="badge badge-ok">{detail.flow.status}</span>
        </div>
        <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
          <select
            className="select"
            style={{ width: 155, fontSize: 12 }}
            value={runtimeChoice}
            onChange={(e) => setRuntimeChoice(e.target.value)}
            title="选择节点/Step 派发时使用的 Runtime"
          >
            <option value="">工作流默认 Runtime</option>
            <option value="zero">zero (内置仿真)</option>
            <option value="claude-code">claude-code</option>
            <option value="codex">codex</option>
            <option value="opencode">opencode</option>
            <option value="cursor">cursor</option>
          </select>
          {detail.approvals.some((a) => a.status === "pending") && (
            <button className="btn btn-primary" onClick={onOpenApprovals}>
              <ShieldAlert size={14} /> 处理待审批项 (
              {detail.approvals.filter((a) => a.status === "pending").length})
            </button>
          )}
          <button className="btn" onClick={handleRecover}>
            <RotateCcw size={14} /> 断点恢复扫描
          </button>
        </div>
      </div>

      {busyMsg && (
        <div className="card" style={{ padding: "8px 12px", fontSize: 12.5, borderColor: "var(--accent)" }}>
          {busyMsg}
        </div>
      )}

      <div className="flow-detail-grid">
        {/* 左栏：节点与动态子图树 */}
        <div className="panel-col">
          <div className="panel-header">
            <span>
              <GitBranch size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              节点与 Step 拓扑
            </span>
          </div>
          <div className="panel-body">
            {detail.nodes.map((n) => {
              const isSelected = selectedNode === n.node_key;
              const nodeSteps = detail.steps.filter((s) => s.node_key === n.node_key);
              return (
                <div
                  key={n.node_key}
                  className="card"
                  style={{
                    cursor: "pointer",
                    marginLeft: n.parent_node_key ? 14 : 0,
                    borderColor: isSelected ? "var(--accent)" : "var(--border)",
                  }}
                  onClick={() => setSelectedNode(n.node_key)}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <strong style={{ fontSize: 12.5 }}>{n.title}</strong>
                    <span className="badge">{n.status}</span>
                  </div>
                  <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
                    {n.node_key} · {n.runtime_id ?? "-"} · 运行 {n.attempts} · 返工 {n.rework_count}
                  </div>
                  {nodeSteps.length > 0 && (
                    <div style={{ marginTop: 6, display: "flex", flexDirection: "column", gap: 3 }}>
                      {nodeSteps.map((s) => (
                        <div
                          key={s.step_key}
                          style={{
                            fontSize: 11,
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            padding: "2px 6px",
                            background: "var(--bg)",
                            borderRadius: 4,
                            gap: 6,
                          }}
                        >
                          <span>↳ {s.step_id}</span>
                          <span style={{ display: "flex", gap: 6, alignItems: "center" }}>
                            <span>{s.status}</span>
                            {(s.status === "ready" || s.status === "reworking") && (
                              <button
                                className="btn"
                                style={{ padding: "1px 6px", fontSize: 10 }}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  void handleRunStep(s.step_key);
                                }}
                              >
                                执行
                              </button>
                            )}
                          </span>
                        </div>
                      ))}
                    </div>
                  )}
                  <div style={{ display: "flex", gap: 6, marginTop: 8, flexWrap: "wrap" }}>
                    {n.mode === "dynamic_dag" && n.status === "ready" && (
                      <button
                        className="btn btn-primary"
                        style={{ padding: "3px 8px", fontSize: 11 }}
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleExpandDynamic(n.node_key);
                        }}
                      >
                        展开动态子图
                      </button>
                    )}
                    {n.mode !== "dynamic_dag" && (n.status === "ready" || n.status === "reworking") && (
                      <button
                        className="btn"
                        style={{ padding: "3px 8px", fontSize: 11 }}
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleRunNode(n.node_key);
                        }}
                      >
                        <Play size={11} /> 派发执行
                      </button>
                    )}
                    {n.status === "completed" && (
                      <button
                        className="btn"
                        style={{ padding: "3px 8px", fontSize: 11 }}
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleRework(n.node_key);
                        }}
                      >
                        局部返工
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>

        {/* 中栏：总编排 Agent 对话区 */}
        <div className="panel-col">
          <div className="panel-header">
            <span>
              <Bot size={14} style={{ verticalAlign: "middle", marginRight: 6 }} />
              编排 Agent 主对话（唯一人工指令入口）
            </span>
          </div>
          <div className="panel-body">
            {orchMessages.length === 0 ? (
              <div style={{ color: "var(--text-muted)", fontSize: 12.5 }}>
                向编排 Agent 发送指令以查询工作流状态、调整上下文或协调返工。
              </div>
            ) : (
              orchMessages.map((m) => (
                <div
                  key={m.id}
                  className="card"
                  style={{
                    background: m.role === "human" ? "var(--accent-soft)" : "var(--bg-panel)",
                  }}
                >
                  <div style={{ fontSize: 11, color: "var(--text-muted)", marginBottom: 4 }}>
                    {m.role === "human" ? "人类用户" : "ZeroFlow 编排 Agent"} · {m.created_at}
                  </div>
                  <div style={{ fontSize: 13, whiteSpace: "pre-wrap" }}>{m.content}</div>
                </div>
              ))
            )}
          </div>
          <div
            style={{
              padding: 10,
              borderTop: "1px solid var(--border)",
              display: "flex",
              gap: 8,
            }}
          >
            <input
              className="input"
              placeholder="输入消息给编排 Agent（如：汇报当前状态）..."
              value={chatInput}
              onChange={(e) => setChatInput(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") void handleSendChat();
              }}
            />
            <button className="btn btn-primary" onClick={handleSendChat}>
              <Send size={14} /> 发送
            </button>
          </div>
        </div>

        {/* 右栏：执行 Agent 只读观测 / 交付件 / README & RESUME */}
        <div className="panel-col">
          <div className="panel-header" style={{ gap: 6 }}>
            <button
              className={`btn ${rightTab === "subagent" ? "btn-primary" : ""}`}
              style={{ padding: "4px 8px", fontSize: 11.5 }}
              onClick={() => setRightTab("subagent")}
            >
              Agent 详情
            </button>
            <button
              className={`btn ${rightTab === "artifacts" ? "btn-primary" : ""}`}
              style={{ padding: "4px 8px", fontSize: 11.5 }}
              onClick={() => setRightTab("artifacts")}
            >
              交付件 ({detail.artifacts.length})
            </button>
            <button
              className={`btn ${rightTab === "docs" ? "btn-primary" : ""}`}
              style={{ padding: "4px 8px", fontSize: 11.5 }}
              onClick={() => setRightTab("docs")}
            >
              README / RESUME
            </button>
          </div>

          <div className="panel-body">
            {rightTab === "subagent" && (
              <>
                <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                  节点 <code>{selectedNode ?? "-"}</code> 只读执行轨迹：
                </div>
                {liveBuffer && (
                  <div className="card" style={{ padding: 8, borderColor: "var(--accent)" }}>
                    <div style={{ fontSize: 11, color: "var(--accent)", marginBottom: 4 }}>
                      实时流式输出（120Hz 合并缓冲）
                    </div>
                    <pre className="mono-box">{liveBuffer}</pre>
                  </div>
                )}
                {subMessages.length === 0 ? (
                  <div style={{ fontSize: 12, color: "var(--text-muted)" }}>暂无子 Agent 对话记录。</div>
                ) : (
                  subMessages.map((item) => (
                    <div key={item.id} className="card" style={{ padding: 8 }}>
                      <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11 }}>
                        <span className="badge">{item.role}</span>
                        <span style={{ color: "var(--text-muted)" }}>{item.runtime_id}</span>
                      </div>
                      <pre className="mono-box" style={{ marginTop: 6 }}>
                        {item.content}
                      </pre>
                    </div>
                  ))
                )}
              </>
            )}

            {rightTab === "artifacts" && (
              <>
                {detail.artifacts.map((a) => (
                  <div key={`${a.artifact_key}@${a.version}`} className="card" style={{ padding: 8 }}>
                    <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12 }}>
                      <strong>
                        <FileCode2 size={12} style={{ verticalAlign: "middle", marginRight: 4 }} />
                        {a.artifact_key} (v{a.version})
                      </strong>
                      <span className="badge">{a.artifact_type}</span>
                    </div>
                    <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
                      {a.relative_path} · {a.size_bytes} bytes
                    </div>
                    {a.artifact_type !== "binary" && (
                      <button
                        className="btn"
                        style={{ marginTop: 6, padding: "3px 8px", fontSize: 11 }}
                        onClick={async () => {
                          const d = await api.getArtifactDiff(
                            workspaceId,
                            flowId,
                            a.artifact_key,
                            a.version > 1 ? a.version - 1 : 0,
                            a.version
                          );
                          setDiffText(d);
                        }}
                      >
                        查看版本 Diff
                      </button>
                    )}
                  </div>
                ))}
                {diffText !== null && <pre className="mono-box">{diffText || "(无文本差异)"}</pre>}
              </>
            )}

            {rightTab === "docs" && (
              <>
                <div className="nav-section-title">README.md (自动物化)</div>
                <pre className="mono-box">{detail.readme_md}</pre>
                <div className="nav-section-title" style={{ marginTop: 8 }}>
                  RESUME.md (断点恢复指南)
                </div>
                <pre className="mono-box">{detail.resume_md}</pre>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
