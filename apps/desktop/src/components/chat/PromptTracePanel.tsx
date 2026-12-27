import { useMemo, useState } from "react";
import {
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  FileCode2,
  Layers,
  Terminal,
} from "lucide-react";
import { MarkdownContent } from "./MarkdownContent";
import type { PromptTrace } from "./chatTypes";

function formatBytes(bytes?: number): string {
  if (!bytes || bytes <= 0) return "0 B";
  if (bytes < 1024) return `${bytes} B`;
  return `${(bytes / 1024).toFixed(1)} KB`;
}

function CopyTextButton({
  text,
  label = "复制",
  title,
}: {
  text: string;
  label?: string;
  title?: string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    if (typeof navigator !== "undefined" && navigator.clipboard && text) {
      void navigator.clipboard.writeText(text).then(() => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1400);
      });
    }
  };

  return (
    <button
      type="button"
      className="zf-prompt-copy-btn"
      title={title ?? label}
      aria-label={title ?? label}
      onClick={(e) => {
        e.stopPropagation();
        handleCopy();
      }}
    >
      {copied ? <Check size={12} strokeWidth={1.5} /> : <Copy size={12} strokeWidth={1.5} />}
      <span>{copied ? "已复制" : label}</span>
    </button>
  );
}

function buildLayerSummary(trace: PromptTrace): string {
  const layers = trace.layers;
  if (!layers) return "";
  const parts: string[] = [];
  if (layers.l1_agent_bytes > 0) parts.push(`L1 角色 ${formatBytes(layers.l1_agent_bytes)}`);
  if (layers.l2_contract_bytes > 0) parts.push(`L2 契约 ${formatBytes(layers.l2_contract_bytes)}`);
  if (layers.l3_skills_bytes > 0) parts.push(`L3 技能 ${formatBytes(layers.l3_skills_bytes)}`);
  if (layers.l4_dynamic_bytes > 0) parts.push(`L4 动态 ${formatBytes(layers.l4_dynamic_bytes)}`);
  return parts.join(" · ");
}

function hasManifestDetails(trace: PromptTrace): boolean {
  return Boolean(
    trace.agent_source_path ||
      trace.skill_delivery ||
      trace.resume_session_id ||
      trace.delivery_mode ||
      (trace.skills && trace.skills.length > 0) ||
      (trace.mcp_servers && trace.mcp_servers.length > 0) ||
      (trace.hooks && trace.hooks.length > 0) ||
      (trace.degradations && trace.degradations.length > 0)
  );
}

function ManifestDetailList({ trace }: { trace: PromptTrace }) {
  return (
    <div className="zf-prompt-manifest">
      {trace.agent_source_path && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">Agent 来源</span>
          <code className="zf-prompt-manifest-val zf-mono">{trace.agent_source_path}</code>
        </div>
      )}
      {trace.delivery_mode && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">投递方式</span>
          <code className="zf-prompt-manifest-val zf-mono">{trace.delivery_mode}</code>
        </div>
      )}
      {trace.skill_delivery && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">技能挂载</span>
          <code className="zf-prompt-manifest-val zf-mono">{trace.skill_delivery}</code>
        </div>
      )}
      {trace.resume_session_id && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">恢复会话</span>
          <code className="zf-prompt-manifest-val zf-mono">{trace.resume_session_id}</code>
        </div>
      )}
      {trace.skills && trace.skills.length > 0 && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">Skills</span>
          <div className="zf-prompt-manifest-list">
            {trace.skills.map((sk) => (
              <div key={`${sk.id}-${sk.path ?? ""}`} className="zf-prompt-manifest-item">
                <code className="zf-mono">{sk.id}</code>
                {sk.mandatory && <span className="zf-prompt-tag">必遵</span>}
                {sk.path && <span className="zf-prompt-manifest-path zf-mono">{sk.path}</span>}
              </div>
            ))}
          </div>
        </div>
      )}
      {trace.mcp_servers && trace.mcp_servers.length > 0 && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">MCP</span>
          <code className="zf-prompt-manifest-val zf-mono">{trace.mcp_servers.join(", ")}</code>
        </div>
      )}
      {trace.hooks && trace.hooks.length > 0 && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">Hooks</span>
          <div className="zf-prompt-manifest-list">
            {trace.hooks.map((hk, idx) => (
              <code key={idx} className="zf-prompt-manifest-path zf-mono">
                {hk}
              </code>
            ))}
          </div>
        </div>
      )}
      {trace.degradations && trace.degradations.length > 0 && (
        <div className="zf-prompt-manifest-row">
          <span className="zf-prompt-manifest-key">能力降级</span>
          <div className="zf-prompt-manifest-list">
            {trace.degradations.map((deg, idx) => (
              <span key={idx} className="zf-prompt-manifest-warn">
                {deg}
              </span>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}

/** 通用「完整提示词」展开面板：用于人类消息、审批唤醒工具消息与编排工坊助手回合。 */
export function PromptTracePanel({
  trace,
  defaultTab = "user",
}: {
  trace: PromptTrace;
  defaultTab?: "user" | "system" | "manifest";
}) {
  const hasSystem = Boolean(trace.system_prompt && trace.system_prompt.trim().length > 0);
  const hasManifest = hasManifestDetails(trace);
  const initialTab =
    defaultTab === "system" && hasSystem
      ? "system"
      : defaultTab === "manifest" && hasManifest
      ? "manifest"
      : "user";
  const [tab, setTab] = useState<"user" | "system" | "manifest">(initialTab);

  const userText = trace.user_prompt ?? "";
  const systemText = trace.system_prompt ?? "";
  const userBytes = trace.user_prompt_bytes ?? new TextEncoder().encode(userText).length;
  const sysBytes = trace.system_prompt_bytes ?? new TextEncoder().encode(systemText).length;
  const layerSummary = useMemo(() => buildLayerSummary(trace), [trace]);
  const copyAllPayload = useMemo(() => {
    const sections: string[] = [];
    if (systemText.trim()) {
      sections.push(`=== System Prompt (${formatBytes(sysBytes)}) ===\n${systemText}`);
    }
    sections.push(`=== User Prompt (${formatBytes(userBytes)}) ===\n${userText}`);
    return sections.join("\n\n");
  }, [sysBytes, systemText, userBytes, userText]);

  return (
    <div className="zf-prompt-panel" role="region" aria-label="完整提示词详情">
      <div className="zf-prompt-panel-head">
        <div className="zf-prompt-tabs" role="tablist">
          <button
            type="button"
            role="tab"
            aria-selected={tab === "user"}
            className={`zf-prompt-tab ${tab === "user" ? "is-active" : ""}`.trim()}
            onClick={() => setTab("user")}
          >
            <Terminal size={12} strokeWidth={1.5} />
            <span>User Prompt</span>
            <span className="zf-prompt-tab-size zf-tabular">{formatBytes(userBytes)}</span>
          </button>
          {hasSystem && (
            <button
              type="button"
              role="tab"
              aria-selected={tab === "system"}
              className={`zf-prompt-tab ${tab === "system" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("system")}
            >
              <FileCode2 size={12} strokeWidth={1.5} />
              <span>{trace.is_resume ? "System Delta" : "System Prompt"}</span>
              <span className="zf-prompt-tab-size zf-tabular">{formatBytes(sysBytes)}</span>
            </button>
          )}
          {hasManifest && (
            <button
              type="button"
              role="tab"
              aria-selected={tab === "manifest"}
              className={`zf-prompt-tab ${tab === "manifest" ? "is-active" : ""}`.trim()}
              onClick={() => setTab("manifest")}
            >
              <Layers size={12} strokeWidth={1.5} />
              <span>装配清单</span>
            </button>
          )}
        </div>
        <div className="zf-prompt-head-actions">
          <CopyTextButton
            text={tab === "system" ? systemText : tab === "user" ? userText : copyAllPayload}
            label={tab === "system" ? "复制 System" : tab === "user" ? "复制 User" : "复制全部"}
          />
          {hasSystem && tab !== "manifest" && (
            <CopyTextButton text={copyAllPayload} label="复制全部" />
          )}
        </div>
      </div>

      {tab === "user" && (
        <pre className="zf-prompt-pre zf-mono">{userText || "（空）"}</pre>
      )}

      {tab === "system" && hasSystem && (
        <div className="zf-prompt-system-wrap">
          {layerSummary && <div className="zf-prompt-layer-bar zf-tabular">{layerSummary}</div>}
          <pre className="zf-prompt-pre zf-mono">{systemText}</pre>
        </div>
      )}

      {tab === "manifest" && <ManifestDetailList trace={trace} />}
    </div>
  );
}

/** 节点任务派发 / 唤醒节点续跑 / Agent 消息通知卡片正文：默认直接展示完整 User Prompt，下方可展开完整 System Prompt 与清单。 */
export function DispatchPromptCardBody({
  content,
  dispatchHeader,
  promptTrace,
}: {
  content: string;
  dispatchHeader?: string;
  promptTrace?: PromptTrace;
}) {
  const [sysOpen, setSysOpen] = useState(false);
  const [manifestOpen, setManifestOpen] = useState(false);

  const hasTrace = Boolean(promptTrace);
  const userPrompt = promptTrace?.user_prompt?.trim() ? promptTrace.user_prompt : "";
  const systemPrompt = promptTrace?.system_prompt ?? "";
  const hasSystem = systemPrompt.trim().length > 0;
  const hasManifest = promptTrace ? hasManifestDetails(promptTrace) : false;

  const userBytes =
    promptTrace?.user_prompt_bytes ?? new TextEncoder().encode(userPrompt || content).length;
  const sysBytes =
    promptTrace?.system_prompt_bytes ?? new TextEncoder().encode(systemPrompt).length;
  const layerSummary = useMemo(
    () => (promptTrace ? buildLayerSummary(promptTrace) : ""),
    [promptTrace]
  );

  // 解析卡片标题行：优先使用结构化 dispatchHeader，否则从历史 Markdown 首行提取
  const { headerText, fallbackBody } = useMemo(() => {
    if (dispatchHeader && dispatchHeader.trim()) {
      return { headerText: dispatchHeader.trim(), fallbackBody: content };
    }
    const m = /^\*\*([^\r\n]+)\*\*\r?\n\r?\n([\s\S]*)$/.exec(content);
    if (m) {
      return { headerText: m[1].trim(), fallbackBody: m[2] };
    }
    return { headerText: "", fallbackBody: content };
  }, [content, dispatchHeader]);

  const displayedUserPrompt = userPrompt || fallbackBody;
  const fullCopyText = useMemo(() => {
    const parts: string[] = [];
    if (headerText) parts.push(headerText);
    if (systemPrompt.trim()) {
      parts.push(`=== System Prompt (${formatBytes(sysBytes)}) ===\n${systemPrompt}`);
    }
    parts.push(`=== User Prompt (${formatBytes(userBytes)}) ===\n${displayedUserPrompt}`);
    return parts.join("\n\n");
  }, [displayedUserPrompt, headerText, sysBytes, systemPrompt, userBytes]);

  return (
    <div className="zf-dispatch-card">
      <div className="zf-dispatch-card-head">
        <div className="zf-dispatch-card-title">
          {headerText || "节点任务派发"}
        </div>
        <div className="zf-dispatch-card-actions">
          <span className="zf-dispatch-card-size zf-tabular">
            User {formatBytes(userBytes)}
            {hasSystem ? ` · System ${formatBytes(sysBytes)}` : ""}
          </span>
          <CopyTextButton
            text={fullCopyText}
            label="复制全文"
            title="复制完整提示词（含注入上下文与系统提示词）"
          />
        </div>
      </div>

      <div className="zf-dispatch-card-body">
        <MarkdownContent content={displayedUserPrompt} compact />
      </div>

      {hasTrace && (hasSystem || hasManifest) && (
        <div className="zf-dispatch-card-extras">
          {hasSystem && (
            <div className="zf-dispatch-extra-block">
              <div className="zf-dispatch-extra-bar">
                <button
                  type="button"
                  className="zf-dispatch-extra-toggle"
                  onClick={() => setSysOpen((v) => !v)}
                >
                  <span className="zf-dispatch-extra-title-row">
                    {sysOpen ? (
                      <ChevronDown size={13} strokeWidth={1.5} />
                    ) : (
                      <ChevronRight size={13} strokeWidth={1.5} />
                    )}
                    <FileCode2 size={13} strokeWidth={1.5} />
                    <span>
                      {promptTrace?.is_resume ? "系统增量提示词（System Delta）" : "系统提示词（System Prompt）"}
                    </span>
                  </span>
                  <span className="zf-dispatch-extra-meta zf-tabular">
                    {formatBytes(sysBytes)}
                    {layerSummary ? ` · ${layerSummary}` : ""}
                  </span>
                </button>
                <CopyTextButton text={systemPrompt} label="复制" title="复制完整系统提示词" />
              </div>
              {sysOpen && <pre className="zf-prompt-pre zf-mono">{systemPrompt}</pre>}
            </div>
          )}

          {hasManifest && (
            <div className="zf-dispatch-extra-block">
              <div className="zf-dispatch-extra-bar">
                <button
                  type="button"
                  className="zf-dispatch-extra-toggle"
                  onClick={() => setManifestOpen((v) => !v)}
                >
                  <span className="zf-dispatch-extra-title-row">
                    {manifestOpen ? (
                      <ChevronDown size={13} strokeWidth={1.5} />
                    ) : (
                      <ChevronRight size={13} strokeWidth={1.5} />
                    )}
                    <Layers size={13} strokeWidth={1.5} />
                    <span>上下文装配清单</span>
                  </span>
                  <span className="zf-dispatch-extra-meta zf-tabular">
                    {[
                      promptTrace?.agent_source_path ? "Agent" : "",
                      promptTrace?.skills?.length ? `${promptTrace.skills.length} Skills` : "",
                      promptTrace?.mcp_servers?.length ? `${promptTrace.mcp_servers.length} MCP` : "",
                      promptTrace?.hooks?.length ? `${promptTrace.hooks.length} Hooks` : "",
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                  </span>
                </button>
              </div>
              {manifestOpen && promptTrace && <ManifestDetailList trace={promptTrace} />}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
