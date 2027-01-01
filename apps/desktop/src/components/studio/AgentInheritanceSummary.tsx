import type { AgentProfile, RuntimeView } from "../../types";
import {
  formatReasoningEffortLabel,
  resolveModelDisplayInfo,
  resolveNodeEffectiveRuntime,
} from "../../utils/runtimeDisplay";
import { FollowRuntimeIcon, ModelBrandIcon, RuntimeBrandIcon } from "../ui";
import { normalizeAgentId, resolveAgentProfile } from "./studioModel";

interface Props {
  agentRef?: string | null;
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  roleHint?: string;
}

/** 紧凑两行静默摘要，展示所选 Agent 的继承模型与能力计数 */
export function AgentInheritanceSummary({
  agentRef,
  agents,
  runtimeConfigs,
}: Props) {
  const normId = normalizeAgentId(agentRef);
  const agent = resolveAgentProfile(agents, agentRef);

  if (!normId) {
    return <div className="zf-agent-inline-meta is-empty">未绑定 Agent</div>;
  }

  if (!agent) {
    return (
      <div className="zf-agent-inline-meta is-warn">
        未在本地找到 <code className="zf-mono">{normId}</code>
      </div>
    );
  }

  const rtObj = agent.runtime_id
    ? runtimeConfigs.find((r) => r.runtime_id === agent.runtime_id)
    : null;
  const effectiveRt = resolveNodeEffectiveRuntime({
    agentRuntime: agent.runtime_id,
    runtimeConfigs,
  });
  const rawModelId = agent.model_id ?? rtObj?.default_model ?? null;
  const modelInfo = rawModelId
    ? resolveModelDisplayInfo(runtimeConfigs, effectiveRt.runtimeId, rawModelId)
    : null;
  const effortLabel = formatReasoningEffortLabel(
    agent.reasoning_effort ?? rtObj?.default_reasoning_effort ?? null
  );
  const envCount = Object.keys(agent.env ?? {}).length;
  const enabledHooksCount = (agent.hooks ?? []).filter((h) => h.enabled).length;

  const summaryLine = [
    effectiveRt.displayName,
    modelInfo ? modelInfo.label : "跟随会话",
    effortLabel || null,
  ]
    .filter(Boolean)
    .join(" · ");
  const countsLine = [
    `Skills ${agent.skills.length}`,
    `MCP ${agent.mcps.length}`,
    `Hooks ${enabledHooksCount}`,
    envCount > 0 ? `Env ${envCount}` : null,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div className="zf-agent-inline-meta" aria-label="Agent 继承能力摘要">
      <div
        className="zf-agent-inline-meta-primary"
        title={summaryLine}
        style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}
      >
        {effectiveRt.isFollow || !effectiveRt.runtimeId ? (
          <FollowRuntimeIcon size={12} title="运行时：跟随会话" />
        ) : (
          <RuntimeBrandIcon runtimeId={effectiveRt.runtimeId} size={12} />
        )}
        <span className="zf-truncate">{effectiveRt.displayName}</span>
        <span>·</span>
        {modelInfo ? (
          <>
            <ModelBrandIcon modelId={rawModelId} modelName={modelInfo.label} size={12} />
            <span className={modelInfo.isFriendly ? "zf-truncate" : "zf-mono zf-truncate"}>
              {modelInfo.label}
            </span>
          </>
        ) : (
          <span>跟随会话</span>
        )}
        {effortLabel && (
          <>
            <span>·</span>
            <span>{effortLabel}</span>
          </>
        )}
      </div>
      <div className="zf-agent-inline-meta-counts zf-tabular">{countsLine}</div>
    </div>
  );
}
