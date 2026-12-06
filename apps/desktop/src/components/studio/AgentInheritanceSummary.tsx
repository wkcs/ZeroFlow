import { Bot, Link2, AlertCircle } from "lucide-react";
import type { AgentProfile, RuntimeView } from "../../types";
import { Badge } from "../ui";
import { normalizeAgentId, resolveAgentProfile } from "./studioModel";

interface Props {
  agentRef?: string | null;
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  roleHint?: string;
}

export function AgentInheritanceSummary({
  agentRef,
  agents,
  runtimeConfigs,
  roleHint,
}: Props) {
  const normId = normalizeAgentId(agentRef);
  const agent = resolveAgentProfile(agents, agentRef);

  if (!normId) {
    return (
      <div className="zf-studio-agent-card is-empty">
        <div className="zf-studio-agent-card-head">
          <span className="zf-studio-agent-card-title">
            <AlertCircle size={12} /> 未绑定 Agent
          </span>
        </div>
        <div className="zf-studio-agent-card-note">
          请选择一个 Agent；Runtime、模型、思考等级、Skills、MCP、CLI、Hooks、环境变量与系统提示词将自动跟随所选 Agent。
        </div>
      </div>
    );
  }

  if (!agent) {
    return (
      <div className="zf-studio-agent-card is-warn">
        <div className="zf-studio-agent-card-head">
          <span className="zf-studio-agent-card-title">
            <AlertCircle size={12} /> 未在本地配置中找到 <code className="zf-inline-code">{normId}</code>
          </span>
        </div>
        <div className="zf-studio-agent-card-note">
          运行时将按 ID 尝试加载该 Agent 或回退至工作区默认配置。可在「设置 → Agents」中管理。
        </div>
      </div>
    );
  }

  const rtObj = agent.runtime_id
    ? runtimeConfigs.find((r) => r.runtime_id === agent.runtime_id)
    : null;
  const runtimeLabel = rtObj?.display_name ?? agent.runtime_id ?? "跟随工作区默认";
  const modelLabel = agent.model_id ?? rtObj?.default_model ?? "跟随 Runtime 默认";
  const effortLabel = agent.reasoning_effort ?? rtObj?.default_reasoning_effort ?? null;
  const envCount = Object.keys(agent.env ?? {}).length;
  const enabledHooksCount = (agent.hooks ?? []).filter((h) => h.enabled).length;

  return (
    <div className="zf-studio-agent-card" aria-label="Agent 继承能力摘要">
      <div className="zf-studio-agent-card-head">
        <span className="zf-studio-agent-card-title">
          <Link2 size={11} /> 跟随 Agent 继承配置
        </span>
        <Badge variant="neutral" mono>
          <Bot size={10} /> {agent.id}
        </Badge>
      </div>

      {agent.description && (
        <div className="zf-studio-agent-card-desc" title={agent.description}>
          {agent.description}
        </div>
      )}

      <div className="zf-studio-agent-kv-grid">
        <div className="zf-studio-agent-kv">
          <span className="zf-studio-agent-k">Runtime</span>
          <span className="zf-studio-agent-v zf-mono">{runtimeLabel}</span>
        </div>
        <div className="zf-studio-agent-kv">
          <span className="zf-studio-agent-k">模型</span>
          <span className="zf-studio-agent-v zf-mono">{modelLabel}</span>
        </div>
        {effortLabel && (
          <div className="zf-studio-agent-kv">
            <span className="zf-studio-agent-k">思考等级</span>
            <span className="zf-studio-agent-v zf-mono">{effortLabel}</span>
          </div>
        )}
        <div className="zf-studio-agent-kv">
          <span className="zf-studio-agent-k">提示词</span>
          <span className="zf-studio-agent-v">
            {agent.system_prompt?.trim()
              ? `已配置 (${agent.system_prompt.trim().length} 字)`
              : "默认"}
          </span>
        </div>
      </div>

      <div className="zf-studio-agent-chips">
        <Badge variant="neutral">Skills {agent.skills.length}</Badge>
        <Badge variant="neutral">MCP {agent.mcps.length}</Badge>
        <Badge variant="neutral">CLI {agent.cli_tools.length}</Badge>
        <Badge variant="neutral">Hooks {enabledHooksCount}</Badge>
        {envCount > 0 && <Badge variant="neutral">Env {envCount}</Badge>}
      </div>

      <div className="zf-studio-agent-card-note">
        {roleHint ?? "以上能力均只读继承，如需调整请前往「设置 → Agents」。"}
      </div>
    </div>
  );
}
