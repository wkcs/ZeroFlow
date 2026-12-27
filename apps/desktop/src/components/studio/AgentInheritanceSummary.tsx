import type { AgentProfile, RuntimeView } from "../../types";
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
  const runtimeLabel = rtObj?.display_name ?? agent.runtime_id ?? "跟随会话";
  const rawModelId = agent.model_id ?? rtObj?.default_model ?? null;
  const modelLabel = rawModelId
    ? (rtObj?.scan?.models.find((m) => m.id === rawModelId)?.display_name ?? rawModelId)
    : "跟随会话";
  const effortLabel = agent.reasoning_effort ?? rtObj?.default_reasoning_effort ?? null;
  const envCount = Object.keys(agent.env ?? {}).length;
  const enabledHooksCount = (agent.hooks ?? []).filter((h) => h.enabled).length;

  const summaryLine = [runtimeLabel, modelLabel, effortLabel].filter(Boolean).join(" · ");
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
      <div className="zf-agent-inline-meta-primary zf-mono" title={summaryLine}>
        {summaryLine}
      </div>
      <div className="zf-agent-inline-meta-counts zf-tabular">{countsLine}</div>
    </div>
  );
}
