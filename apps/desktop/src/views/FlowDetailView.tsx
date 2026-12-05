import { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  Bot,
  FileCode2,
  FileText,
  GitBranch,
  PanelRightClose,
  PanelRightOpen,
  Radio,
  RotateCcw,
  ShieldAlert,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import { ChatComposer } from "../components/chat/ChatComposer";
import { CodexChatTimeline } from "../components/chat/CodexChatTimeline";
import type { ChatAttachment, SlashCommandDef } from "../components/chat/chatTypes";
import { FlowTopologyGraph } from "../components/flow/FlowTopologyGraph";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  EmptyState,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  StatusBadge,
  ToastBanner,
} from "../components/ui";
import type { FlowDetail, RuntimeInfo, TranscriptItemRecord } from "../types";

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
  runtimes: RuntimeInfo[];
  onBack: () => void;
  onOpenApprovals: () => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function FlowDetailView({
  workspaceId,
  flowId,
  runtimes,
  onBack,
  onOpenApprovals,
}: Props) {
  const [detail, setDetail] = useState<FlowDetail | null>(null);
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [orchMessages, setOrchMessages] = useState<TranscriptItemRecord[]>([]);
  const [subMessages, setSubMessages] = useState<TranscriptItemRecord[]>([]);
  const [liveBuffer, setLiveBuffer] = useState<string>("");
  const [runtimeChoice, setRuntimeChoice] = useState<string>("codex");
  const [modelChoice, setModelChoice] = useState<string>("gpt-5-codex");
  const [rightOpen, setRightOpen] = useState(true);
  const [rightTab, setRightTab] = useState<"subagent" | "artifacts" | "docs">("subagent");
  const [docTab, setDocTab] = useState<"readme" | "resume">("readme");
  const [diffText, setDiffText] = useState<string | null>(null);
  const [diffArtifact, setDiffArtifact] = useState<string | null>(null);
  const [busyMsg, setBusyMsg] = useState<string | null>(null);

  const pendingDeltasRef = useRef<AgentStreamDeltaPayload[]>([]);
  const rafScheduledRef = useRef(false);

  const loadAll = useCallback(async () => {
    const d = await api.getFlowDetail(workspaceId, flowId);
    setDetail(d);
    setSelectedNode((prev) => prev ?? d.nodes[0]?.node_key ?? null);
    const orch = await api.listTranscripts(flowId, "orchestrator");
    setOrchMessages(orch);
  }, [workspaceId, flowId]);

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
            .map(
              (d) =>
                `[${d.node_key}${d.step_key ? `/${d.step_key}` : ""} | ${d.role}] ${d.content}`
            )
            .join("\n");
          setLiveBuffer((prev) => `${prev ? `${prev}\n` : ""}${appended}`.slice(-12000));
        });
      }
    }).then((fn) => cleanups.push(fn));

    return () => {
      active = false;
      for (const fn of cleanups) fn();
    };
  }, [workspaceId, flowId, loadAll]);

  useEffect(() => {
    if (!selectedNode) return;
    void api.listTranscripts(flowId, "subagent", selectedNode).then(setSubMessages);
  }, [flowId, selectedNode, detail?.flow.updated_at]);

  const handleSendChat = async ({
    text,
    attachments,
    slashCommand,
  }: {
    text: string;
    attachments: ChatAttachment[];
    slashCommand?: string;
  }) => {
    const parts: string[] = [];
    if (modelChoice) parts.push(`[model:${modelChoice}]`);
    if (attachments.length > 0) {
      parts.push(`[files:${attachments.map((a) => a.name).join(",")}]`);
    }
    const baseText = text || (slashCommand ?? "");
    parts.push(baseText);

    const textAttachments = attachments.filter((a) => a.textPreview);
    if (textAttachments.length > 0) {
      const snippets = textAttachments
        .map((a) => `\n\n--- ${a.name} ---\n${a.textPreview!.slice(0, 4000)}`)
        .join("");
      parts.push(snippets);
    }

    await api.chatOrchestrator(workspaceId, flowId, parts.join(" "));
    await loadAll();
  };

  const handleRunNode = useCallback(
    async (nodeKey: string) => {
      const rtOverride = runtimeChoice || undefined;
      setLiveBuffer("");
      setBusyMsg(`${nodeKey} → ${rtOverride ?? "default"}`);
      try {
        await api.executeNodeWithRuntime(
          workspaceId,
          flowId,
          nodeKey,
          `执行节点 ${nodeKey}`,
          rtOverride
        );
        await loadAll();
        setBusyMsg(null);
      } catch (e) {
        setBusyMsg(String(e));
        await loadAll();
      }
    },
    [workspaceId, flowId, runtimeChoice, loadAll]
  );

  const handleRunStep = useCallback(
    async (stepKey: string) => {
      const rtOverride = runtimeChoice || undefined;
      setLiveBuffer("");
      setBusyMsg(`${stepKey} → ${rtOverride ?? "default"}`);
      try {
        await api.executeStepWithRuntime(
          workspaceId,
          flowId,
          stepKey,
          `执行 Step ${stepKey}`,
          rtOverride
        );
        await loadAll();
        setBusyMsg(null);
      } catch (e) {
        setBusyMsg(String(e));
        await loadAll();
      }
    },
    [workspaceId, flowId, runtimeChoice, loadAll]
  );

  const handleExpandDynamic = useCallback(
    async (containerKey: string) => {
      setBusyMsg(`正在展开 ${containerKey}...`);
      try {
        await api.expandDynamicNode(workspaceId, flowId, containerKey);
        await loadAll();
        setBusyMsg(null);
      } catch (e) {
        setBusyMsg(String(e));
      }
    },
    [workspaceId, flowId, loadAll]
  );

  const handleRework = useCallback(
    async (nodeKey: string) => {
      await api.triggerRework(workspaceId, flowId, nodeKey, "手动触发局部返工");
      await loadAll();
    },
    [workspaceId, flowId, loadAll]
  );

  const handleRecover = async () => {
    const rec = await api.recoverFlow(workspaceId, flowId);
    setBusyMsg(
      rec.interrupted_steps.length > 0
        ? `中断步: ${rec.interrupted_steps.join(", ")}`
        : "恢复扫描完成，无中断步"
    );
    await loadAll();
  };

  const handleExecuteSlash = async (cmd: SlashCommandDef): Promise<boolean> => {
    if (!detail) return false;
    switch (cmd.command) {
      case "/expand": {
        const readyDyn = detail.nodes.find(
          (n) => n.mode === "dynamic_dag" && n.status === "ready"
        );
        if (readyDyn) {
          await handleExpandDynamic(readyDyn.node_key);
        } else {
          setBusyMsg("当前没有处于就绪状态的 dynamic_dag 节点");
        }
        return true;
      }
      case "/dispatch": {
        const readyNode = detail.nodes.find(
          (n) => n.mode !== "dynamic_dag" && (n.status === "ready" || n.status === "reworking")
        );
        if (readyNode) {
          await handleRunNode(readyNode.node_key);
        } else {
          setBusyMsg("当前没有可派发的就绪节点");
        }
        return true;
      }
      case "/rework": {
        if (selectedNode) {
          await handleRework(selectedNode);
        } else {
          setBusyMsg("请先在左侧流程图选中节点");
        }
        return true;
      }
      case "/diff": {
        setRightOpen(true);
        setRightTab("artifacts");
        return true;
      }
      case "/recover": {
        await handleRecover();
        return true;
      }
      default:
        return false;
    }
  };

  if (!detail) {
    return (
      <Card padding="lg" style={{ margin: "32px auto", maxWidth: 360 }}>
        <EmptyState title="加载中..." />
      </Card>
    );
  }

  const pendingApprovals = detail.approvals.filter((a) => a.status === "pending").length;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Button variant="secondary" size="sm" onClick={onBack}>
            <ArrowLeft size={14} /> 返回
          </Button>
          <h2 className="zf-view-title">{detail.flow.workflow_name}</h2>
          <Badge variant="neutral" mono>
            {detail.flow.flow_id}
          </Badge>
          <StatusBadge status={detail.flow.status} />
        </div>

        <div className="zf-view-actions">
          {pendingApprovals > 0 && (
            <Button variant="primary" size="sm" onClick={onOpenApprovals}>
              <ShieldAlert size={14} /> 待审批 ({pendingApprovals})
            </Button>
          )}
          <Button variant="secondary" size="sm" onClick={() => void handleRecover()}>
            <RotateCcw size={14} /> 恢复扫描
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title={rightOpen ? "收起右侧面板" : "展开右侧面板"}
            aria-label="切换右侧面板"
            onClick={() => setRightOpen((prev) => !prev)}
          >
            {rightOpen ? <PanelRightClose size={15} /> : <PanelRightOpen size={15} />}
          </Button>
        </div>
      </div>

      {busyMsg && (
        <ToastBanner tone="info" onClose={() => setBusyMsg(null)}>
          {busyMsg}
        </ToastBanner>
      )}

      <div className={`zf-flow-detail-grid ${rightOpen ? "" : "is-right-collapsed"}`.trim()}>
        {/* 左栏：动态带箭头拓扑流程图 */}
        <Panel>
          <PanelHeader
            title="节点拓扑"
            icon={<GitBranch size={14} />}
            actions={
              <Badge variant="neutral" className="zf-tabular">
                {detail.nodes.length}
              </Badge>
            }
          />
          <div style={{ flex: 1, minHeight: 0, position: "relative" }}>
            <FlowTopologyGraph
              nodes={detail.nodes}
              steps={detail.steps}
              selectedNodeKey={selectedNode}
              onSelectNode={setSelectedNode}
              onRunNode={(nk) => void handleRunNode(nk)}
              onRunStep={(sk) => void handleRunStep(sk)}
              onExpandDynamic={(nk) => void handleExpandDynamic(nk)}
              onRework={(nk) => void handleRework(nk)}
            />
          </div>
        </Panel>

        {/* 中栏：Codex 风格对话区 + 增强输入器 */}
        <Panel>
          <PanelHeader
            title="编排会话"
            icon={<Bot size={14} />}
            actions={
              <Badge variant="neutral" mono>
                {modelChoice}
              </Badge>
            }
          />

          <CodexChatTimeline items={orchMessages} />

          <ChatComposer
            runtimes={runtimes}
            selectedRuntimeId={runtimeChoice}
            selectedModelId={modelChoice}
            onSelectModel={(rtId, mId) => {
              setRuntimeChoice(rtId);
              setModelChoice(mId);
            }}
            onSend={handleSendChat}
            onExecuteSlash={handleExecuteSlash}
          />
        </Panel>

        {/* 右栏：轨迹 / 产物 / 文档 */}
        {rightOpen && (
          <Panel>
            <PanelHeader>
              <SegmentedControl<"subagent" | "artifacts" | "docs">
                fullWidth
                value={rightTab}
                onChange={setRightTab}
                options={[
                  { value: "subagent", label: "轨迹" },
                  { value: "artifacts", label: "交付件", count: detail.artifacts.length },
                  { value: "docs", label: "文档" },
                ]}
              />
            </PanelHeader>

            <PanelBody>
              {rightTab === "subagent" && (
                <>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      fontSize: "var(--zf-text-xs)",
                      color: "var(--zf-text-muted)",
                    }}
                  >
                    <code className="zf-inline-code">{selectedNode ?? "-"}</code>
                    <Badge variant="neutral">Read-Only</Badge>
                  </div>

                  {liveBuffer && (
                    <Card variant="subtle" padding="sm" style={{ borderColor: "var(--zf-info-border)" }}>
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          gap: 6,
                          fontSize: "var(--zf-text-2xs)",
                          color: "var(--zf-info-fg)",
                          marginBottom: 6,
                        }}
                      >
                        <Radio size={12} /> 实时流
                      </div>
                      <CodeBlock code={liveBuffer} maxHeight={200} />
                    </Card>
                  )}

                  {subMessages.length === 0 ? (
                    <EmptyState icon={<Bot size={16} />} title="暂无轨迹" />
                  ) : (
                    <CodexChatTimeline items={subMessages} />
                  )}
                </>
              )}

              {rightTab === "artifacts" && (
                <>
                  {detail.artifacts.length === 0 ? (
                    <EmptyState icon={<FileCode2 size={16} />} title="暂无交付件" />
                  ) : (
                    detail.artifacts.map((a) => (
                      <Card
                        key={`${a.artifact_key}@${a.version}`}
                        variant="subtle"
                        padding="sm"
                        style={{ display: "flex", flexDirection: "column", gap: 6 }}
                      >
                        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                          <strong
                            className="zf-mono"
                            style={{
                              fontSize: "var(--zf-text-xs)",
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 5,
                            }}
                          >
                            <FileCode2 size={13} />
                            {a.artifact_key} (v{a.version})
                          </strong>
                          <Badge variant={a.artifact_type === "code" ? "accent" : "neutral"}>
                            {a.artifact_type}
                          </Badge>
                        </div>
                        <div
                          className="zf-mono"
                          style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                        >
                          {a.relative_path} · {formatBytes(a.size_bytes)}
                        </div>
                        {a.artifact_type !== "binary" && (
                          <div>
                            <Button
                              variant="outline"
                              size="xs"
                              onClick={async () => {
                                const d = await api.getArtifactDiff(
                                  workspaceId,
                                  flowId,
                                  a.artifact_key,
                                  a.version > 1 ? a.version - 1 : 0,
                                  a.version
                                );
                                setDiffArtifact(`${a.artifact_key} v${a.version}`);
                                setDiffText(d);
                              }}
                            >
                              Diff
                            </Button>
                          </div>
                        )}
                      </Card>
                    ))
                  )}
                  {diffText !== null && (
                    <CodeBlock
                      title={diffArtifact ?? "Diff"}
                      language="diff"
                      code={diffText || "(无文本差异)"}
                      maxHeight={260}
                    />
                  )}
                </>
              )}

              {rightTab === "docs" && (
                <>
                  <SegmentedControl<"readme" | "resume">
                    fullWidth
                    value={docTab}
                    onChange={setDocTab}
                    options={[
                      { value: "readme", label: "README.md", icon: <FileText size={12} /> },
                      { value: "resume", label: "RESUME.md", icon: <RotateCcw size={12} /> },
                    ]}
                  />
                  <CodeBlock
                    title={docTab === "readme" ? "README.md" : "RESUME.md"}
                    language="markdown"
                    code={docTab === "readme" ? detail.readme_md : detail.resume_md}
                  />
                </>
              )}
            </PanelBody>
          </Panel>
        )}
      </div>
    </div>
  );
}
