import { useEffect, useMemo, useRef, useState } from "react";
import { ChevronDown, ChevronRight, Lock, Plus, Trash2 } from "lucide-react";
import { isImeKeyEvent } from "../../utils/ime";
import type {
  AgentHookConfig,
  AgentProfile,
  RuntimeView,
  SharedMcpServer,
  SharedSkill,
} from "../../types";
import { AssetPickerList, type AssetPickerItem } from "../config/AssetPickerList";
import {
  Badge,
  Button,
  Card,
  Field,
  Input,
  NoticeBanner,
  Select,
  Switch,
  SwitchRow,
  Tabs,
  Textarea,
} from "../ui";
import { AgentInheritanceSummary } from "./AgentInheritanceSummary";
import {
  isValidForbiddenWritePath,
  isValidSlug,
  normalizeAgentId,
  type OrchestrationMode,
  type StudioInputSpec,
  type StudioReminderTrigger,
  type StudioSecurityFloor,
  type StudioSessionReminder,
  type StudioSharedConfig,
  type StudioWorkflowDoc,
  type WorkflowInputType,
} from "./studioModel";
import { StudioSection } from "./StudioSection";

interface Props {
  doc: StudioWorkflowDoc;
  /** 稳定文档会话键：仅在切换/加载/新建/还原工作流时变化，编辑 doc.id 时保持不变 */
  docSessionKey?: string | number;
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
  sharedSkills?: SharedSkill[];
  sharedMcps?: SharedMcpServer[];
  isBuiltinWorkflow?: boolean;
  readOnly?: boolean;
  pluginLabel?: string | null;
  onRequestFork?: () => void;
  onUpdateDoc: (mutator: (doc: StudioWorkflowDoc) => void) => void;
}

const INPUT_TYPES: Array<{ value: WorkflowInputType; label: string }> = [
  { value: "markdown", label: "markdown" },
  { value: "string", label: "string" },
  { value: "number", label: "number" },
  { value: "boolean", label: "boolean" },
  { value: "json", label: "json" },
];

/** 内核强制自动挂载的 Skill 标识，不重复出现在工作流共享候选列表中 */
const CORE_SKILL_IDS = new Set([
  "zf-chat",
  "zf-core",
  "zf-orchestrator",
  "zf-plugin-creator",
  "zf-workflow-studio",
]);

/** 内核自动挂载的 MCP 标识，不重复出现在工作流共享候选列表中 */
const CORE_MCP_IDS = new Set(["zeroflow-ui", "zeroflow-core"]);

const HOOK_EVENTS = [
  "PreToolUse",
  "PostToolUse",
  "SessionStart",
  "PreCompact",
] as const;

const REMINDER_WHEN_OPTIONS: Array<{ value: StudioReminderTrigger; label: string }> = [
  { value: "always", label: "始终生效" },
  { value: "recovery_only", label: "仅压缩或恢复时" },
];

const REMINDER_ROLE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "", label: "全角色" },
  { value: "executor", label: "仅执行节点" },
  { value: "orchestrator", label: "仅编排器" },
];

function isPlainRecord(v: unknown): v is Record<string, unknown> {
  return Boolean(v && typeof v === "object" && !Array.isArray(v));
}

function asSafeString(v: unknown): string {
  if (typeof v === "string") return v;
  if (typeof v === "number" || typeof v === "boolean") return String(v);
  return "";
}

function parseLines(raw: string): string[] {
  return Array.from(
    new Set(
      raw
        .split(/\r?\n/)
        .map((s) => s.trim())
        .filter(Boolean)
    )
  );
}

function parseNodeList(raw: string): string[] {
  return Array.from(
    new Set(
      raw
        .split(/[,\uFF0C]/)
        .map((s) => s.trim())
        .filter(Boolean)
    )
  );
}

function serializeReminderRole(roles?: unknown): string {
  if (!Array.isArray(roles) || roles.length === 0) return "";
  const norm = Array.from(
    new Set(roles.map((r) => asSafeString(r).trim().toLowerCase()).filter(Boolean))
  );
  if (norm.length === 1 && (norm[0] === "executor" || norm[0] === "orchestrator")) {
    return norm[0];
  }
  return "";
}

function nextWorkflowHookId(existing: unknown[]): string {
  const used = new Set(
    existing
      .filter(isPlainRecord)
      .map((h) => asSafeString(h.id).trim())
      .filter(Boolean)
  );
  let n = 1;
  while (used.has(`wf-hook-${n}`)) {
    n += 1;
  }
  return `wf-hook-${n}`;
}

function formatTimeoutMs(timeoutMs?: number | null): string {
  return typeof timeoutMs === "number" && Number.isFinite(timeoutMs) && timeoutMs > 0
    ? String(Math.round(timeoutMs))
    : "";
}

function parsePositiveInt(raw: string): number | undefined {
  const trimmed = raw.trim();
  if (!trimmed) return undefined;
  const num = Number(trimmed);
  if (!Number.isFinite(num) || num <= 0) return undefined;
  return Math.round(num);
}

function formatDefaultInput(spec: StudioInputSpec): string {
  if (spec.default === undefined || spec.default === null) return "";
  if (typeof spec.default === "string") return spec.default;
  if (typeof spec.default === "number" || typeof spec.default === "boolean") {
    return String(spec.default);
  }
  try {
    return JSON.stringify(spec.default);
  } catch {
    return String(spec.default);
  }
}

function parseDefaultByType(raw: string, inputType: string): unknown {
  if (raw === "") return undefined;
  if (inputType === "boolean") {
    if (raw === "true") return true;
    if (raw === "false") return false;
    return undefined;
  }
  if (inputType === "number") {
    const num = Number(raw);
    return Number.isNaN(num) ? raw : num;
  }
  if (inputType === "json") {
    try {
      return JSON.parse(raw);
    } catch {
      return raw;
    }
  }
  return raw;
}

function WorkflowInputRow({
  paramKey,
  spec,
  existingKeys,
  expanded,
  readOnly,
  onToggle,
  onRenameKey,
  onUpdate,
  onDelete,
}: {
  paramKey: string;
  spec: StudioInputSpec;
  existingKeys: string[];
  expanded: boolean;
  readOnly: boolean;
  onToggle: () => void;
  onRenameKey: (oldKey: string, newKey: string) => void;
  onUpdate: (next: StudioInputSpec) => void;
  onDelete: () => void;
}) {
  const [keyDraft, setKeyDraft] = useState(paramKey);
  useEffect(() => {
    setKeyDraft(paramKey);
  }, [paramKey]);

  const trimmedKey = keyDraft.trim();
  const keyChanged = trimmedKey !== paramKey;
  const keyDuplicate = keyChanged && existingKeys.includes(trimmedKey);
  const keyValid =
    trimmedKey.length > 0 &&
    /^[a-zA-Z_][a-zA-Z0-9_-]{0,63}$/.test(trimmedKey) &&
    !keyDuplicate;

  const commitKey = () => {
    if (readOnly || !keyChanged) return;
    if (keyValid) {
      onRenameKey(paramKey, trimmedKey);
    } else {
      setKeyDraft(paramKey);
    }
  };

  const defaultStr = formatDefaultInput(spec);

  return (
    <div className="zf-compact-item">
      <div className="zf-compact-item-head">
        <button
          type="button"
          className="zf-compact-item-toggle"
          aria-expanded={expanded}
          onClick={onToggle}
        >
          {expanded ? (
            <ChevronDown size={14} strokeWidth={1.5} />
          ) : (
            <ChevronRight size={14} strokeWidth={1.5} />
          )}
          <span className="zf-compact-item-name zf-mono">{paramKey}</span>
          <span className="zf-compact-item-meta zf-mono">{spec.type || "string"}</span>
          {spec.required && <span className="zf-compact-item-tag">必填</span>}
        </button>
        {!readOnly && (
          <button
            type="button"
            className="zf-compact-item-del"
            title="删除参数"
            aria-label="删除参数"
            onClick={onDelete}
          >
            <Trash2 size={14} strokeWidth={1.5} />
          </button>
        )}
      </div>

      {expanded && (
        <div className="zf-compact-item-body">
          <div className="zf-form-grid-2">
            <Field
              label="键名"
              hint={
                !keyValid
                  ? keyDuplicate
                    ? "键名重复"
                    : "字母或下划线开头"
                  : undefined
              }
            >
              <Input
                className="zf-mono"
                value={keyDraft}
                disabled={readOnly}
                placeholder="requirement"
                onChange={(e) => setKeyDraft(e.target.value)}
                onBlur={commitKey}
                onKeyDown={(e) => {
                  if (isImeKeyEvent(e)) return;
                  if (e.key === "Enter") {
                    e.currentTarget.blur();
                  }
                }}
              />
            </Field>
            <Field label="类型">
              <Select
                value={spec.type || "string"}
                disabled={readOnly}
                onChange={(e) => {
                  const nextType = e.target.value;
                  onUpdate({
                    ...spec,
                    type: nextType,
                    default:
                      nextType === "boolean"
                        ? typeof spec.default === "boolean"
                          ? spec.default
                          : undefined
                        : spec.default,
                  });
                }}
              >
                {INPUT_TYPES.map((t) => (
                  <option key={t.value} value={t.value}>
                    {t.label}
                  </option>
                ))}
              </Select>
            </Field>
          </div>

          <div className="zf-form-grid-2">
            <Field label="标签">
              <Input
                value={spec.label ?? ""}
                disabled={readOnly}
                placeholder="可选"
                onChange={(e) =>
                  onUpdate({
                    ...spec,
                    label: e.target.value || undefined,
                  })
                }
              />
            </Field>

            <Field label="默认值">
              {spec.type === "boolean" ? (
                <Select
                  disabled={readOnly}
                  value={
                    spec.default === true ? "true" : spec.default === false ? "false" : ""
                  }
                  onChange={(e) =>
                    onUpdate({
                      ...spec,
                      default: parseDefaultByType(e.target.value, "boolean"),
                    })
                  }
                >
                  <option value="">不设置</option>
                  <option value="true">true</option>
                  <option value="false">false</option>
                </Select>
              ) : (
                <Input
                  disabled={readOnly}
                  className={
                    spec.type === "number" || spec.type === "json" ? "zf-mono" : undefined
                  }
                  type={spec.type === "number" ? "number" : "text"}
                  value={defaultStr}
                  placeholder="可选"
                  onChange={(e) =>
                    onUpdate({
                      ...spec,
                      default: parseDefaultByType(e.target.value, spec.type || "string"),
                    })
                  }
                />
              )}
            </Field>
          </div>

          <SwitchRow
            label="必填"
            checked={Boolean(spec.required)}
            disabled={readOnly}
            onChange={(checked) =>
              onUpdate({
                ...spec,
                required: checked || undefined,
              })
            }
          />
        </div>
      )}
    </div>
  );
}

/** 单条工作流级 Hook 配置卡片（兼容 command 与缺省/builtin 条目，不静默改写 kind） */
function WorkflowCustomHookCard({
  sessionKey,
  index,
  hook,
  readOnly,
  onUpdate,
  onDelete,
}: {
  sessionKey: string;
  index: number;
  hook: AgentHookConfig;
  readOnly: boolean;
  onUpdate: (next: AgentHookConfig) => void;
  onDelete: () => void;
}) {
  const hookRecord = hook as unknown as Record<string, unknown>;
  const safeId = asSafeString(hookRecord.id).trim();
  const externalMatcher = asSafeString(hookRecord.matcher);
  const externalCommand = asSafeString(hookRecord.command);
  const externalTimeoutStr = formatTimeoutMs(
    typeof hookRecord.timeout_ms === "number" ? hookRecord.timeout_ms : undefined
  );

  const [matcherDraft, setMatcherDraft] = useState(externalMatcher);
  const [commandDraft, setCommandDraft] = useState(externalCommand);
  const [timeoutDraft, setTimeoutDraft] = useState(externalTimeoutStr);
  const prevSyncKeyRef = useRef(`${sessionKey}:${safeId}`);

  // 切换工作流或外部 YAML 修改时同步草稿，输入空格或数字中间态时不跳光标
  useEffect(() => {
    const syncKey = `${sessionKey}:${safeId}`;
    const targetChanged = prevSyncKeyRef.current !== syncKey;
    prevSyncKeyRef.current = syncKey;

    setMatcherDraft((prev) =>
      targetChanged || prev.trim() !== externalMatcher.trim() ? externalMatcher : prev
    );
    setCommandDraft((prev) =>
      targetChanged || prev.trim() !== externalCommand.trim() ? externalCommand : prev
    );
    setTimeoutDraft((prev) => {
      if (targetChanged) return externalTimeoutStr;
      const parsedPrev = formatTimeoutMs(parsePositiveInt(prev));
      return parsedPrev !== externalTimeoutStr ? externalTimeoutStr : prev;
    });
  }, [sessionKey, safeId, externalMatcher, externalCommand, externalTimeoutStr]);

  // 与 studioModel.ts 及后端 AgentHookKind::default() 保持一致：仅显式 "command" 为命令型，缺省视作内置 Hook
  const isBuiltin = hookRecord.kind !== "command";
  const enabled = hookRecord.enabled !== false;
  const rawEvent = asSafeString(hookRecord.event).trim();
  // 与后端 exec_spec_builder.rs 缺省事件回退 "PreToolUse" 的运行时语义保持一致
  const hookEvent = rawEvent || "PreToolUse";
  const hasUnknownEvent =
    hookEvent.length > 0 && !HOOK_EVENTS.includes(hookEvent as (typeof HOOK_EVENTS)[number]);

  return (
    <Card variant="subtle" padding="sm" radius="md" className="zf-hook-row">
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
        }}
      >
        <div
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: 6,
            minWidth: 0,
          }}
        >
          <code className="zf-mono zf-studio-id-chip" title={safeId || `wf-hook-${index + 1}`}>
            {safeId || `wf-hook-${index + 1}`}
          </code>
          {isBuiltin && <Badge variant="neutral">内置</Badge>}
        </div>
        <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
          <Switch
            checked={enabled}
            disabled={readOnly}
            ariaLabel={`启用 Hook ${safeId || index + 1}`}
            title={enabled ? "已启用" : "已禁用"}
            onChange={(checked) => {
              if (readOnly) return;
              onUpdate({ ...hook, enabled: checked });
            }}
          />
          {!readOnly && (
            <button
              type="button"
              className="zf-compact-item-del"
              title="删除 Hook"
              aria-label="删除 Hook"
              onClick={onDelete}
            >
              <Trash2 size={14} strokeWidth={1.5} />
            </button>
          )}
        </div>
      </div>

      {isBuiltin ? (
        <div className="zf-studio-empty-hint zf-mono">
          {rawEvent || "内置 Hook"}
          {externalMatcher.trim() ? ` · ${externalMatcher.trim()}` : ""}
        </div>
      ) : (
        <>
          <Field label="触发事件">
            <Select
              value={hookEvent}
              disabled={readOnly}
              onChange={(e) => {
                if (readOnly) return;
                onUpdate({ ...hook, event: e.target.value });
              }}
            >
              {hasUnknownEvent && <option value={hookEvent}>{hookEvent}</option>}
              {HOOK_EVENTS.map((ev) => (
                <option key={ev} value={ev}>
                  {ev}
                </option>
              ))}
            </Select>
          </Field>

          <div className="zf-form-grid-2">
            <Field label="匹配器">
              <Input
                className="zf-mono"
                value={matcherDraft}
                disabled={readOnly}
                placeholder="* / Write|Edit / Bash"
                onChange={(e) => {
                  if (readOnly) return;
                  const val = e.target.value;
                  setMatcherDraft(val);
                  onUpdate({ ...hook, matcher: val });
                }}
              />
            </Field>

            <Field label="超时 (ms)">
              <Input
                className="zf-mono"
                type="number"
                min={100}
                step={500}
                value={timeoutDraft}
                disabled={readOnly}
                placeholder="10000"
                onChange={(e) => {
                  if (readOnly) return;
                  const val = e.target.value;
                  setTimeoutDraft(val);
                  const parsed = parsePositiveInt(val);
                  onUpdate({ ...hook, timeout_ms: parsed });
                }}
              />
            </Field>
          </div>

          <Field
            label="执行命令"
            hint={enabled && !commandDraft.trim() ? "不能为空" : undefined}
          >
            <Input
              className="zf-mono"
              value={commandDraft}
              disabled={readOnly}
              placeholder="例如：echo '[hook] post-write check ok'"
              onChange={(e) => {
                if (readOnly) return;
                const val = e.target.value;
                setCommandDraft(val);
                onUpdate({ ...hook, command: val });
              }}
            />
          </Field>
        </>
      )}
    </Card>
  );
}

/** 单条工作流级会话恢复提醒折叠行 */
function WorkflowReminderRow({
  sessionKey,
  reminder,
  expanded,
  readOnly,
  onToggle,
  onUpdate,
  onDelete,
}: {
  sessionKey: string;
  reminder: StudioSessionReminder;
  expanded: boolean;
  readOnly: boolean;
  onToggle: () => void;
  onUpdate: (next: StudioSessionReminder) => void;
  onDelete: () => void;
}) {
  const remRecord = reminder as unknown as Record<string, unknown>;
  const externalTitle = asSafeString(remRecord.title);
  const externalWhen: StudioReminderTrigger =
    remRecord.when === "recovery_only" ? "recovery_only" : "always";
  const externalRole = serializeReminderRole(remRecord.roles);
  const externalNodesJoined = Array.isArray(remRecord.nodes)
    ? remRecord.nodes.map((n) => asSafeString(n).trim()).filter(Boolean).join(", ")
    : "";
  const externalContent = asSafeString(remRecord.content);

  const [titleDraft, setTitleDraft] = useState(externalTitle);
  const [whenDraft, setWhenDraft] = useState<StudioReminderTrigger>(externalWhen);
  const [roleDraft, setRoleDraft] = useState(externalRole);
  const [nodesDraft, setNodesDraft] = useState(externalNodesJoined);
  const [contentDraft, setContentDraft] = useState(externalContent);
  const prevExternalRef = useRef({
    sessionKey,
    title: externalTitle,
    when: externalWhen,
    role: externalRole,
    nodes: externalNodesJoined,
    content: externalContent,
  });

  // 仅在切换工作流或对应外部归一化值变化时同步草稿：
  // 1) 编辑尾部逗号、空格与换行时不跳光标；
  // 2) 编辑 YAML 手写的空正文提醒其他字段时不覆盖本地草稿，待补齐正文后一次性提交
  useEffect(() => {
    const prevExt = prevExternalRef.current;
    const sessionChanged = prevExt.sessionKey !== sessionKey;
    const titleChanged = prevExt.title !== externalTitle;
    const whenChanged = prevExt.when !== externalWhen;
    const roleChanged = prevExt.role !== externalRole;
    const nodesChanged = prevExt.nodes !== externalNodesJoined;
    const contentChanged = prevExt.content !== externalContent;
    prevExternalRef.current = {
      sessionKey,
      title: externalTitle,
      when: externalWhen,
      role: externalRole,
      nodes: externalNodesJoined,
      content: externalContent,
    };

    setTitleDraft((prev) =>
      sessionChanged || (titleChanged && prev.trim() !== externalTitle.trim())
        ? externalTitle
        : prev
    );
    if (sessionChanged || whenChanged) {
      setWhenDraft(externalWhen);
    }
    if (sessionChanged || roleChanged) {
      setRoleDraft(externalRole);
    }
    setNodesDraft((prev) =>
      sessionChanged || (nodesChanged && parseNodeList(prev).join(", ") !== externalNodesJoined)
        ? externalNodesJoined
        : prev
    );
    setContentDraft((prev) =>
      sessionChanged || (contentChanged && prev.trim() !== externalContent.trim())
        ? externalContent
        : prev
    );
  }, [sessionKey, externalTitle, externalWhen, externalRole, externalNodesJoined, externalContent]);

  /** 合并本地草稿并在正文非空时提交；正文为空时暂留本地草稿，避免被 sanitizeWorkflowDoc 静默移除整条提醒 */
  const commitDraftIfContentReady = (overrides: {
    title?: string;
    when?: StudioReminderTrigger;
    role?: string;
    nodes?: string;
    content?: string;
  }) => {
    const nextTitle = overrides.title ?? titleDraft;
    const nextWhen = overrides.when ?? whenDraft;
    const nextRole = overrides.role ?? roleDraft;
    const nextNodesRaw = overrides.nodes ?? nodesDraft;
    const nextContent = overrides.content ?? contentDraft;
    if (!nextContent.trim()) return;
    const nodes = parseNodeList(nextNodesRaw);
    onUpdate({
      ...reminder,
      title: nextTitle.trim() ? nextTitle : undefined,
      when: nextWhen,
      roles: nextRole ? [nextRole] : undefined,
      nodes: nodes.length > 0 ? nodes : undefined,
      content: nextContent,
    });
  };

  const isMissingContent = !contentDraft.trim();
  const displayTitle = titleDraft.trim() || "工作流纪律提醒";
  const scopeMeta = nodesDraft.trim() || contentDraft.trim();

  return (
    <div className="zf-compact-item">
      <div className="zf-compact-item-head">
        <button
          type="button"
          className="zf-compact-item-toggle"
          aria-expanded={expanded}
          onClick={onToggle}
        >
          {expanded ? (
            <ChevronDown size={14} strokeWidth={1.5} />
          ) : (
            <ChevronRight size={14} strokeWidth={1.5} />
          )}
          <span className="zf-compact-item-name" title={displayTitle}>
            {displayTitle}
          </span>
          {scopeMeta && (
            <span className="zf-compact-item-meta" title={scopeMeta}>
              {scopeMeta}
            </span>
          )}
          {isMissingContent && <Badge variant="warn">缺正文</Badge>}
          <span className="zf-compact-item-tag">
            {whenDraft === "recovery_only" ? "仅恢复" : "始终"}
          </span>
        </button>
        {!readOnly && (
          <button
            type="button"
            className="zf-compact-item-del"
            title="删除提醒"
            aria-label="删除提醒"
            onClick={onDelete}
          >
            <Trash2 size={14} strokeWidth={1.5} />
          </button>
        )}
      </div>

      {expanded && (
        <div className="zf-compact-item-body">
          <Field label="标题">
            <Input
              value={titleDraft}
              disabled={readOnly}
              placeholder="工作流纪律提醒"
              onChange={(e) => {
                if (readOnly) return;
                const val = e.target.value;
                setTitleDraft(val);
                commitDraftIfContentReady({ title: val });
              }}
            />
          </Field>

          <div className="zf-form-grid-2">
            <Field label="触发时机">
              <Select
                value={whenDraft}
                disabled={readOnly}
                onChange={(e) => {
                  if (readOnly) return;
                  const nextWhen: StudioReminderTrigger =
                    e.target.value === "recovery_only" ? "recovery_only" : "always";
                  setWhenDraft(nextWhen);
                  commitDraftIfContentReady({ when: nextWhen });
                }}
              >
                {REMINDER_WHEN_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </Select>
            </Field>

            <Field label="适用角色">
              <Select
                value={roleDraft}
                disabled={readOnly}
                onChange={(e) => {
                  if (readOnly) return;
                  const nextRole = e.target.value;
                  setRoleDraft(nextRole);
                  commitDraftIfContentReady({ role: nextRole });
                }}
              >
                {REMINDER_ROLE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </Select>
            </Field>
          </div>

          <Field label="适用节点" hint="逗号分隔，留空表示全节点">
            <Input
              className="zf-mono"
              value={nodesDraft}
              disabled={readOnly}
              placeholder="例如：brainstorm, implement"
              onChange={(e) => {
                if (readOnly) return;
                const val = e.target.value;
                setNodesDraft(val);
                commitDraftIfContentReady({ nodes: val });
              }}
            />
          </Field>

          <Field
            label="提醒正文"
            hint={
              isMissingContent
                ? externalContent.trim()
                  ? "正文不能为空，留空失焦将恢复原内容"
                  : "请先填写提醒正文，填写后以上修改将自动保存"
                : undefined
            }
          >
            <Textarea
              rows={3}
              value={contentDraft}
              disabled={readOnly}
              placeholder="输入注入到会话上下文的提醒正文"
              onChange={(e) => {
                if (readOnly) return;
                const val = e.target.value;
                setContentDraft(val);
                commitDraftIfContentReady({ content: val });
              }}
              onBlur={() => {
                if (!contentDraft.trim() && externalContent.trim()) {
                  setContentDraft(externalContent);
                }
              }}
            />
          </Field>
        </div>
      )}
    </div>
  );
}

export function WorkflowInspectorPanel({
  doc,
  docSessionKey,
  agents,
  runtimeConfigs,
  sharedSkills = [],
  sharedMcps = [],
  isBuiltinWorkflow = false,
  readOnly = false,
  pluginLabel,
  onUpdateDoc,
}: Props) {
  const docIdSafe = asSafeString(doc.id);
  const sessionKey = docSessionKey !== undefined ? String(docSessionKey) : docIdSafe;
  const sharedObj = isPlainRecord(doc.shared) ? (doc.shared as StudioSharedConfig) : undefined;
  const sharedSkillsList = Array.isArray(sharedObj?.skills)
    ? Array.from(new Set(sharedObj.skills.map((item) => asSafeString(item).trim()).filter(Boolean)))
    : [];
  const sharedMcpsList = Array.isArray(sharedObj?.mcp)
    ? Array.from(new Set(sharedObj.mcp.map((item) => asSafeString(item).trim()).filter(Boolean)))
    : [];
  const rawSharedHooks: unknown[] = Array.isArray(sharedObj?.custom_hooks)
    ? sharedObj.custom_hooks
    : [];
  const sharedCustomHookEntries = rawSharedHooks
    .map((item, rawIdx) => ({ item, rawIdx }))
    .filter(
      (entry): entry is { item: AgentHookConfig; rawIdx: number } => isPlainRecord(entry.item)
    );
  const rawReminders: unknown[] = Array.isArray(doc.session_reminders) ? doc.session_reminders : [];
  const reminderEntries = rawReminders
    .map((item, rawIdx) => ({ item, rawIdx }))
    .filter(
      (entry): entry is { item: StudioSessionReminder; rawIdx: number } =>
        isPlainRecord(entry.item)
    );
  const rawSecurityFloor = isPlainRecord(doc.security_floor)
    ? (doc.security_floor as StudioSecurityFloor)
    : undefined;
  const forbiddenPathsList = Array.isArray(rawSecurityFloor?.forbidden_write_paths)
    ? rawSecurityFloor.forbidden_write_paths
        .map((item) => asSafeString(item).trim())
        .filter(Boolean)
    : [];

  const forbiddenPathsJoined = forbiddenPathsList.join("\n");

  const [wfTab, setWfTab] = useState<"basic" | "policy">("basic");
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [expandedReminderIdx, setExpandedReminderIdx] = useState<number | null>(null);
  const [reminderOpenEpoch, setReminderOpenEpoch] = useState(0);
  const [hookListEpoch, setHookListEpoch] = useState(0);
  const [reminderListEpoch, setReminderListEpoch] = useState(0);
  const [forbiddenPathsDraft, setForbiddenPathsDraft] = useState(forbiddenPathsJoined);
  const prevSessionKeyRef = useRef(sessionKey);

  // 仅在真正切换/重载工作流（sessionKey 变化）时重置折叠态与草稿，编辑工作流 ID 时保持展开与草稿稳定
  useEffect(() => {
    const sessionChanged = prevSessionKeyRef.current !== sessionKey;
    prevSessionKeyRef.current = sessionKey;
    if (sessionChanged) {
      setWfTab("basic");
      setExpandedKey(null);
      setExpandedReminderIdx(null);
      setReminderOpenEpoch(0);
      setHookListEpoch(0);
      setReminderListEpoch(0);
    }
    setForbiddenPathsDraft((prev) =>
      sessionChanged || parseLines(prev).join("\n") !== forbiddenPathsJoined
        ? forbiddenPathsJoined
        : prev
    );
  }, [sessionKey, forbiddenPathsJoined]);

  const skillPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedSkills
      .filter((sk) => !CORE_SKILL_IDS.has(sk.id))
      .map((sk) => ({
        id: sk.id,
        name: sk.name,
        meta: sk.id,
        badge: sk.plugin_id ?? undefined,
      }));
  }, [sharedSkills]);

  const mcpPickerItems = useMemo<AssetPickerItem[]>(() => {
    return sharedMcps
      .filter((m) => !CORE_MCP_IDS.has(m.id))
      .map((m) => ({
        id: m.id,
        name: m.name,
        meta: m.id,
        badge: m.plugin_id ?? (m.transport || undefined),
      }));
  }, [sharedMcps]);

  const idValid = isValidSlug(docIdSafe);
  const orchAgentNorm = normalizeAgentId(
    isPlainRecord(doc.orchestrator) ? asSafeString(doc.orchestrator.agent) : ""
  );

  const sortedAgents = [...agents].sort((a, b) => {
    const pa = a.role_kind === "orchestrator" ? 0 : 1;
    const pb = b.role_kind === "orchestrator" ? 0 : 1;
    if (pa !== pb) return pa - pb;
    return a.id.localeCompare(b.id);
  });

  const inputEntries = Object.entries(doc.inputs ?? {});
  const existingInputKeys = inputEntries.map(([k]) => k);

  const sharedTotalCount =
    sharedSkillsList.length + sharedMcpsList.length + sharedCustomHookEntries.length;

  const securityFloor = {
    readonly_zeroflow: true,
    disallow_native_ask: true,
    disallow_native_subagent: rawSecurityFloor?.disallow_native_subagent ?? true,
    allow_orchestrator_patch: Boolean(rawSecurityFloor?.allow_orchestrator_patch),
    require_approval_for_patch: rawSecurityFloor?.require_approval_for_patch ?? true,
    protect_secrets: rawSecurityFloor?.protect_secrets ?? true,
  };

  const invalidForbiddenPaths = forbiddenPathsList.filter((p) => !isValidForbiddenWritePath(p));

  /** 计算经 sanitizeWorkflowDoc 过滤掉非对象/空正文项后，目标原始下标对应的新有效索引 */
  const mapReminderIndexAfterSanitize = (
    targetRawIdx: number | null,
    opts?: {
      overrideIdx?: number;
      overrideContent?: string;
      removedRawIdx?: number;
    }
  ): number | null => {
    if (targetRawIdx === null || targetRawIdx === opts?.removedRawIdx) return null;
    let mappedIdx = 0;
    for (const entry of reminderEntries) {
      if (entry.rawIdx === opts?.removedRawIdx) continue;
      const content =
        entry.rawIdx === opts?.overrideIdx
          ? opts.overrideContent ?? ""
          : asSafeString((entry.item as unknown as Record<string, unknown>).content);
      if (!content.trim()) continue;
      if (entry.rawIdx === targetRawIdx) return mappedIdx;
      mappedIdx += 1;
    }
    return null;
  };

  /** 统一提交文档变更：若本次 sanitizeWorkflowDoc 会清理空正文/非对象提醒项，则同步重映射展开下标并刷新行键防错位 */
  const applyDocUpdate = (
    mutator: (d: StudioWorkflowDoc) => void,
    reminderSyncOpts?: {
      overrideIdx?: number;
      overrideContent?: string;
      removedRawIdx?: number;
      nextExpandedIdx?: number | null;
      forceRefreshList?: boolean;
    }
  ) => {
    if (readOnly) return;
    const willDropReminder =
      Boolean(reminderSyncOpts?.forceRefreshList) ||
      rawReminders.some((item, idx) => {
        if (idx === reminderSyncOpts?.removedRawIdx) return true;
        if (!isPlainRecord(item)) return true;
        const content =
          idx === reminderSyncOpts?.overrideIdx
            ? reminderSyncOpts.overrideContent ?? ""
            : asSafeString(item.content);
        return content.trim().length === 0;
      });
    if (willDropReminder) {
      setReminderListEpoch((n) => n + 1);
    }
    if (reminderSyncOpts && "nextExpandedIdx" in reminderSyncOpts) {
      setExpandedReminderIdx(reminderSyncOpts.nextExpandedIdx ?? null);
    } else if (willDropReminder) {
      setExpandedReminderIdx((prev) =>
        mapReminderIndexAfterSanitize(prev, {
          overrideIdx: reminderSyncOpts?.overrideIdx,
          overrideContent: reminderSyncOpts?.overrideContent,
          removedRawIdx: reminderSyncOpts?.removedRawIdx,
        })
      );
    }
    onUpdateDoc(mutator);
  };

  /** 合并更新 doc.shared，完整保留 runtime / model / reasoning_effort / hooks / env 等既有字段 */
  const updateShared = (updater: (cur: StudioSharedConfig) => StudioSharedConfig) => {
    if (readOnly) return;
    applyDocUpdate((d) => {
      const cur = isPlainRecord(d.shared) ? (d.shared as StudioSharedConfig) : {};
      d.shared = updater({ ...cur });
    });
  };

  /** 合并更新 doc.security_floor，完整保留 protect_secrets / forbidden_write_paths 及既有开关 */
  const updateSecurityFloor = (patch: Partial<StudioSecurityFloor>) => {
    if (readOnly) return;
    applyDocUpdate((d) => {
      const cur = isPlainRecord(d.security_floor)
        ? (d.security_floor as StudioSecurityFloor)
        : {};
      d.security_floor = {
        ...cur,
        readonly_zeroflow: true,
        disallow_native_ask: true,
        disallow_native_subagent: cur.disallow_native_subagent ?? true,
        allow_orchestrator_patch: Boolean(cur.allow_orchestrator_patch),
        require_approval_for_patch: cur.require_approval_for_patch ?? true,
        protect_secrets: cur.protect_secrets ?? true,
        ...patch,
      };
    });
  };

  const handleAddInput = () => {
    if (readOnly) return;
    let candidate = "param_1";
    let n = inputEntries.length + 1;
    while (doc.inputs?.[candidate]) {
      candidate = `param_${n}`;
      n += 1;
    }
    applyDocUpdate((d) => {
      d.inputs = d.inputs ?? {};
      d.inputs[candidate] = {
        type: "string",
        required: false,
      };
    });
    setExpandedKey(candidate);
  };

  const handleAddSharedHook = () => {
    if (readOnly) return;
    updateShared((cur) => {
      const list = Array.isArray(cur.custom_hooks) ? [...cur.custom_hooks] : [];
      list.push({
        id: nextWorkflowHookId(list),
        kind: "command",
        event: "PostToolUse",
        matcher: "*",
        command: "",
        timeout_ms: 10000,
        enabled: true,
      });
      return {
        ...cur,
        custom_hooks: list,
      };
    });
  };

  const handleUpdateSharedHook = (rawIdx: number, nextHook: AgentHookConfig) => {
    if (readOnly) return;
    updateShared((cur) => {
      const list = Array.isArray(cur.custom_hooks) ? [...cur.custom_hooks] : [];
      list[rawIdx] = nextHook;
      return {
        ...cur,
        custom_hooks: list,
      };
    });
  };

  const handleDeleteSharedHook = (rawIdx: number) => {
    if (readOnly) return;
    setHookListEpoch((n) => n + 1);
    updateShared((cur) => {
      const list = (Array.isArray(cur.custom_hooks) ? cur.custom_hooks : []).filter(
        (_, i) => i !== rawIdx
      );
      return {
        ...cur,
        custom_hooks: list.length > 0 ? list : undefined,
      };
    });
  };

  const handleAddReminder = () => {
    if (readOnly) return;
    // 经 sanitizeWorkflowDoc 过滤掉空项后，新增提醒将落在有效提醒末尾
    const nextIdx = reminderEntries.filter(
      (entry) => asSafeString((entry.item as unknown as Record<string, unknown>).content).trim().length > 0
    ).length;
    setReminderOpenEpoch((n) => n + 1);
    applyDocUpdate(
      (d) => {
        const list = Array.isArray(d.session_reminders) ? [...d.session_reminders] : [];
        list.push({
          when: "always",
          content: "请遵循本工作流的执行规范与交付要求。",
        });
        d.session_reminders = list;
      },
      { nextExpandedIdx: nextIdx }
    );
  };

  const handleUpdateReminder = (rawIdx: number, nextReminder: StudioSessionReminder) => {
    if (readOnly) return;
    // 防御性拦截空正文更新，避免触发 sanitizeWorkflowDoc 静默丢弃当前正在编辑的草稿提醒
    if (!asSafeString(nextReminder.content).trim()) return;
    applyDocUpdate(
      (d) => {
        const list = Array.isArray(d.session_reminders) ? [...d.session_reminders] : [];
        list[rawIdx] = nextReminder;
        d.session_reminders = list;
      },
      { overrideIdx: rawIdx, overrideContent: nextReminder.content }
    );
  };

  const handleDeleteReminder = (rawIdx: number) => {
    if (readOnly) return;
    applyDocUpdate(
      (d) => {
        if (!Array.isArray(d.session_reminders)) return;
        const list = d.session_reminders.filter((_, i) => i !== rawIdx);
        if (list.length > 0) {
          d.session_reminders = list;
        } else {
          delete d.session_reminders;
        }
      },
      { removedRawIdx: rawIdx, forceRefreshList: true }
    );
  };

  const showReadonlyBanner = isBuiltinWorkflow || readOnly;
  const wfPolicyBadgeCount =
    sharedTotalCount + reminderEntries.length + forbiddenPathsList.length;

  return (
    <div className="zf-studio-inspector-stack zf-inspector">
      {showReadonlyBanner && (
        <NoticeBanner tone="neutral" icon={<Lock size={14} strokeWidth={1.5} />}>
          插件只读工作流 <code className="zf-mono">{pluginLabel || doc.id}</code>（点击顶栏「派生副本」编辑）
        </NoticeBanner>
      )}

      <div className="zf-inspector-tabs">
        <Tabs<"basic" | "policy">
          value={wfTab}
          onChange={setWfTab}
          ariaLabel="工作流属性分类"
          items={[
            { value: "basic", label: "基础" },
            {
              value: "policy",
              label: "共享与安全",
              count: wfPolicyBadgeCount > 0 ? wfPolicyBadgeCount : undefined,
            },
          ]}
        />
      </div>

      {wfTab === "basic" ? (
        <>
          <StudioSection title="基本信息" collapsible={false}>
            <Field label="名称">
              <Input
                value={doc.name ?? ""}
                disabled={readOnly}
                placeholder="标准交付流"
                onChange={(e) => {
                  const val = e.target.value;
                  applyDocUpdate((d) => {
                    d.name = val;
                  });
                }}
              />
            </Field>

            <div className="zf-form-grid-2">
              <Field label="ID" hint={!idValid ? "小写字母开头" : undefined}>
                <Input
                  className="zf-mono"
                  value={doc.id ?? ""}
                  disabled={readOnly}
                  placeholder="my-workflow"
                  onChange={(e) => {
                    const val = e.target.value.trim();
                    applyDocUpdate((d) => {
                      d.id = val;
                    });
                  }}
                />
              </Field>

              <Field label="版本">
                <Input
                  className="zf-mono"
                  value={doc.version ?? ""}
                  disabled={readOnly}
                  placeholder="1.0.0"
                  onChange={(e) => {
                    const val = e.target.value.trim();
                    applyDocUpdate((d) => {
                      d.version = val;
                    });
                  }}
                />
              </Field>
            </div>

            <Field label="简介">
              <Textarea
                rows={2}
                value={doc.description ?? ""}
                disabled={readOnly}
                placeholder="适用场景（可选）"
                onChange={(e) => {
                  const val = e.target.value;
                  applyDocUpdate((d) => {
                    d.description = val.trim() ? val : undefined;
                  });
                }}
              />
            </Field>
          </StudioSection>

          <StudioSection title="编排策略" collapsible={false}>
            <Field label="调度模式">
              <Select
                aria-label="工作流调度模式"
                value={doc.orchestration_mode ?? ""}
                disabled={readOnly}
                onChange={(e) => {
                  const val = e.target.value as OrchestrationMode | "";
                  applyDocUpdate((d) => {
                    if (val) d.orchestration_mode = val;
                    else delete d.orchestration_mode;
                  });
                }}
              >
                <option value="">默认（全自主编排）</option>
                <option value="supervised">波次监督（推荐）</option>
                <option value="deterministic">确定性直推</option>
                <option value="autonomous">全自主编排</option>
              </Select>
            </Field>

            <Field label="编排 Agent">
              <Select
                value={orchAgentNorm}
                disabled={readOnly}
                onChange={(e) => {
                  const val = e.target.value;
                  applyDocUpdate((d) => {
                    d.orchestrator = { ...d.orchestrator, agent: val || "orchestrator" };
                  });
                }}
              >
                {orchAgentNorm && !agents.some((a) => a.id === orchAgentNorm) && (
                  <option value={orchAgentNorm}>{orchAgentNorm}（未定义）</option>
                )}
                {sortedAgents.map((a) => (
                  <option key={a.id} value={a.id}>
                    {a.name} · {a.id}
                  </option>
                ))}
              </Select>
            </Field>

            <AgentInheritanceSummary
              agentRef={orchAgentNorm}
              agents={agents}
              runtimeConfigs={runtimeConfigs}
            />
          </StudioSection>

          <StudioSection
            title="输入参数"
            badge={
              inputEntries.length > 0 ? (
                <span className="zf-subtab-count zf-tabular">{inputEntries.length}</span>
              ) : undefined
            }
            action={
              !readOnly ? (
                <Button variant="ghost" size="xs" onClick={handleAddInput}>
                  <Plus size={14} strokeWidth={1.5} /> 添加
                </Button>
              ) : undefined
            }
            defaultOpen={inputEntries.length > 0}
          >
            {inputEntries.length === 0 ? (
              <div className="zf-studio-empty-hint">暂无输入参数</div>
            ) : (
              <div className="zf-compact-list">
                {inputEntries.map(([key, spec]) => (
                  <WorkflowInputRow
                    key={key}
                    paramKey={key}
                    spec={spec}
                    existingKeys={existingInputKeys}
                    expanded={expandedKey === key}
                    readOnly={readOnly}
                    onToggle={() => setExpandedKey((prev) => (prev === key ? null : key))}
                    onRenameKey={(oldKey, newKey) => {
                      applyDocUpdate((d) => {
                        if (!d.inputs || !d.inputs[oldKey] || d.inputs[newKey]) return;
                        const nextInputs: Record<string, StudioInputSpec> = {};
                        for (const [k, v] of Object.entries(d.inputs)) {
                          nextInputs[k === oldKey ? newKey : k] = v;
                        }
                        d.inputs = nextInputs;
                      });
                      setExpandedKey(newKey);
                    }}
                    onUpdate={(nextSpec) => {
                      applyDocUpdate((d) => {
                        d.inputs = d.inputs ?? {};
                        d.inputs[key] = nextSpec;
                      });
                    }}
                    onDelete={() => {
                      if (expandedKey === key) setExpandedKey(null);
                      applyDocUpdate((d) => {
                        if (!d.inputs) return;
                        delete d.inputs[key];
                        if (Object.keys(d.inputs).length === 0) {
                          delete d.inputs;
                        }
                      });
                    }}
                  />
                ))}
              </div>
            )}
          </StudioSection>
        </>
      ) : (
        <>
          <StudioSection
            key={`shared-${sessionKey}`}
            title="共享能力"
            badge={
              sharedTotalCount > 0 ? (
                <span className="zf-subtab-count zf-tabular">{sharedTotalCount}</span>
              ) : undefined
            }
            collapsible={false}
          >
            <AssetPickerList
              compact
              label="共享 Skills"
              items={skillPickerItems}
              selectedIds={sharedSkillsList}
              disabled={readOnly}
              searchPlaceholder="搜索 Skill"
              emptyText="未配置"
              onChange={(next) => {
                updateShared((cur) => ({
                  ...cur,
                  skills: next.length > 0 ? next : undefined,
                }));
              }}
            />

            <div className="zf-inspector-divider" />

            <AssetPickerList
              compact
              label="共享 MCP"
              items={mcpPickerItems}
              selectedIds={sharedMcpsList}
              disabled={readOnly}
              searchPlaceholder="搜索 MCP"
              emptyText="未配置"
              onChange={(next) => {
                updateShared((cur) => ({
                  ...cur,
                  mcp: next.length > 0 ? next : undefined,
                }));
              }}
            />

            <div className="zf-inspector-divider" />

            <div className="zf-asset-picker is-compact">
              <div className="zf-asset-picker-head">
                <div className="zf-asset-picker-title-group">
                  <span className="zf-asset-picker-label">自定义 Hooks</span>
                  <span className="zf-asset-picker-count zf-mono zf-tabular">
                    {sharedCustomHookEntries.length}
                  </span>
                </div>
                {!readOnly && (
                  <Button variant="ghost" size="xs" onClick={handleAddSharedHook}>
                    <Plus size={14} strokeWidth={1.5} /> 添加
                  </Button>
                )}
              </div>

              {sharedCustomHookEntries.length === 0 ? (
                <div className="zf-asset-picker-empty-inline">未配置</div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  {sharedCustomHookEntries.map(({ item: hook, rawIdx }, displayIdx) => (
                    <WorkflowCustomHookCard
                      key={`${sessionKey}-hook-${hookListEpoch}-${rawIdx}`}
                      sessionKey={sessionKey}
                      index={displayIdx}
                      hook={hook}
                      readOnly={readOnly}
                      onUpdate={(nextHook) => handleUpdateSharedHook(rawIdx, nextHook)}
                      onDelete={() => handleDeleteSharedHook(rawIdx)}
                    />
                  ))}
                </div>
              )}
            </div>
          </StudioSection>

          <StudioSection
            key={`reminders-${sessionKey}-${reminderOpenEpoch}`}
            title="会话提醒"
            badge={
              reminderEntries.length > 0 ? (
                <span className="zf-subtab-count zf-tabular">{reminderEntries.length}</span>
              ) : undefined
            }
            action={
              !readOnly ? (
                <Button variant="ghost" size="xs" onClick={handleAddReminder}>
                  <Plus size={14} strokeWidth={1.5} /> 添加
                </Button>
              ) : undefined
            }
            defaultOpen={reminderEntries.length > 0 || reminderOpenEpoch > 0}
          >
            {reminderEntries.length === 0 ? (
              <div className="zf-studio-empty-hint">暂无提醒</div>
            ) : (
              <div className="zf-compact-list">
                {reminderEntries.map(({ item: rem, rawIdx }) => (
                  <WorkflowReminderRow
                    key={`${sessionKey}-rem-${reminderListEpoch}-${rawIdx}`}
                    sessionKey={sessionKey}
                    reminder={rem}
                    expanded={expandedReminderIdx === rawIdx}
                    readOnly={readOnly}
                    onToggle={() =>
                      setExpandedReminderIdx((prev) => (prev === rawIdx ? null : rawIdx))
                    }
                    onUpdate={(nextReminder) => handleUpdateReminder(rawIdx, nextReminder)}
                    onDelete={() => handleDeleteReminder(rawIdx)}
                  />
                ))}
              </div>
            )}
          </StudioSection>

          <StudioSection title="安全底线" defaultOpen={true}>
            <div className="zf-studio-security-list">
              <SwitchRow
                label="敏感凭证保护"
                description="禁止读取 .env 与私钥"
                checked={securityFloor.protect_secrets}
                disabled={readOnly}
                onChange={(checked) => {
                  updateSecurityFloor({ protect_secrets: checked });
                }}
              />

              <SwitchRow
                label="禁止原生子代理"
                checked={securityFloor.disallow_native_subagent}
                disabled={readOnly}
                onChange={(checked) => {
                  updateSecurityFloor({ disallow_native_subagent: checked });
                }}
              />

              <SwitchRow
                label="允许活图修改"
                description="仅限未执行节点"
                checked={Boolean(doc.orchestrator?.allow_live_patch)}
                disabled={readOnly}
                onChange={(checked) => {
                  applyDocUpdate((d) => {
                    d.orchestrator = {
                      ...d.orchestrator,
                      agent: d.orchestrator?.agent || "orchestrator",
                      allow_live_patch: checked || undefined,
                    };
                  });
                }}
              />

              <SwitchRow
                label="允许编排改图"
                checked={securityFloor.allow_orchestrator_patch}
                disabled={readOnly}
                onChange={(checked) => {
                  updateSecurityFloor({ allow_orchestrator_patch: checked });
                }}
              />

              <SwitchRow
                label="改图前审批"
                checked={securityFloor.require_approval_for_patch}
                disabled={readOnly || !securityFloor.allow_orchestrator_patch}
                onChange={(checked) => {
                  updateSecurityFloor({ require_approval_for_patch: checked });
                }}
              />
            </div>

            <Field label="禁止写入路径" hint="每行一个相对路径前缀">
              <Textarea
                rows={2}
                className="zf-mono"
                value={forbiddenPathsDraft}
                disabled={readOnly}
                placeholder={"docs/tmp-drafts\n.scratch"}
                onChange={(e) => {
                  if (readOnly) return;
                  const val = e.target.value;
                  setForbiddenPathsDraft(val);
                  const lines = parseLines(val);
                  updateSecurityFloor({
                    forbidden_write_paths: lines.length > 0 ? lines : undefined,
                  });
                }}
              />
            </Field>
            {invalidForbiddenPaths.length > 0 && (
              <div className="zf-studio-empty-hint" style={{ color: "var(--zf-err-fg)" }}>
                路径不合法：{invalidForbiddenPaths.join("、")}（须为相对路径）
              </div>
            )}
          </StudioSection>
        </>
      )}
    </div>
  );
}
