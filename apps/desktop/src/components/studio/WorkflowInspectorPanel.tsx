import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, Lock, Plus, Trash2 } from "lucide-react";
import type { AgentProfile, RuntimeView } from "../../types";
import { Button, Field, Input, NoticeBanner, Select, SwitchRow, Textarea } from "../ui";
import { AgentInheritanceSummary } from "./AgentInheritanceSummary";
import {
  isValidSlug,
  normalizeAgentId,
  type StudioInputSpec,
  type StudioWorkflowDoc,
  type WorkflowInputType,
} from "./studioModel";
import { StudioSection } from "./StudioSection";

interface Props {
  doc: StudioWorkflowDoc;
  agents: AgentProfile[];
  runtimeConfigs: RuntimeView[];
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
            <ChevronDown size={14} strokeWidth={1.6} />
          ) : (
            <ChevronRight size={14} strokeWidth={1.6} />
          )}
          <span className="zf-compact-item-name zf-mono">{paramKey}</span>
          <span className="zf-compact-item-meta zf-mono">{spec.type || "string"}</span>
          {spec.required && <span className="zf-compact-item-tag">必填</span>}
        </button>
        {!readOnly && (
          <button
            type="button"
            className="zf-compact-item-del"
            aria-label="删除参数"
            onClick={onDelete}
          >
            <Trash2 size={14} strokeWidth={1.6} />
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

export function WorkflowInspectorPanel({
  doc,
  agents,
  runtimeConfigs,
  isBuiltinWorkflow = false,
  readOnly = false,
  pluginLabel,
  onUpdateDoc,
}: Props) {
  const [expandedKey, setExpandedKey] = useState<string | null>(null);
  const [criteriaDraft, setCriteriaDraft] = useState(() =>
    (doc.acceptance_criteria ?? []).join("\n")
  );

  // 切换工作流或外部修改时同步验收标准草稿，避免编辑换行时光标跳动
  useEffect(() => {
    setCriteriaDraft((doc.acceptance_criteria ?? []).join("\n"));
  }, [doc.id, (doc.acceptance_criteria ?? []).join("\n")]);

  const idValid = isValidSlug(doc.id ?? "");
  const orchAgentNorm = normalizeAgentId(doc.orchestrator?.agent);

  const sortedAgents = [...agents].sort((a, b) => {
    const pa = a.role_kind === "orchestrator" ? 0 : 1;
    const pb = b.role_kind === "orchestrator" ? 0 : 1;
    if (pa !== pb) return pa - pb;
    return a.id.localeCompare(b.id);
  });

  const inputEntries = Object.entries(doc.inputs ?? {});
  const existingInputKeys = inputEntries.map(([k]) => k);

  const securityFloor = {
    readonly_zeroflow: true,
    disallow_native_ask: true,
    disallow_native_subagent: Boolean(doc.security_floor?.disallow_native_subagent),
    allow_orchestrator_patch: Boolean(doc.security_floor?.allow_orchestrator_patch),
    require_approval_for_patch: doc.security_floor?.require_approval_for_patch ?? true,
  };

  const handleAddInput = () => {
    if (readOnly) return;
    let candidate = "param_1";
    let n = inputEntries.length + 1;
    while (doc.inputs?.[candidate]) {
      candidate = `param_${n}`;
      n += 1;
    }
    onUpdateDoc((d) => {
      d.inputs = d.inputs ?? {};
      d.inputs[candidate] = {
        type: "string",
        required: false,
      };
    });
    setExpandedKey(candidate);
  };

  const showReadonlyBanner = isBuiltinWorkflow || readOnly;

  return (
    <div className="zf-studio-inspector-stack zf-inspector">
      {showReadonlyBanner && (
        <NoticeBanner tone="neutral" icon={<Lock size={14} strokeWidth={1.5} />}>
          来自插件 <code className="zf-mono">{pluginLabel || doc.id}</code>（只读，点顶栏「派生副本」编辑）
        </NoticeBanner>
      )}

      <StudioSection title="基本信息" collapsible={false}>
        <Field label="名称">
          <Input
            value={doc.name ?? ""}
            disabled={readOnly}
            placeholder="例如：标准交付流"
            onChange={(e) => {
              const val = e.target.value;
              onUpdateDoc((d) => {
                d.name = val;
              });
            }}
          />
        </Field>

        <div className="zf-form-grid-2">
          <Field
            label="ID"
            hint={!idValid ? "小写字母开头" : undefined}
          >
            <Input
              className="zf-mono"
              value={doc.id ?? ""}
              disabled={readOnly}
              placeholder="my-workflow"
              onChange={(e) => {
                const val = e.target.value.trim();
                onUpdateDoc((d) => {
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
                onUpdateDoc((d) => {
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
            placeholder="适用场景与背景说明（可选）"
            onChange={(e) => {
              const val = e.target.value;
              onUpdateDoc((d) => {
                d.description = val.trim() ? val : undefined;
              });
            }}
          />
        </Field>

        <Field label="工作流目标">
          <Textarea
            rows={2}
            value={doc.goal ?? ""}
            disabled={readOnly}
            placeholder="以结果和价值描述该工作流要达成的最终目标"
            onChange={(e) => {
              const val = e.target.value;
              onUpdateDoc((d) => {
                d.goal = val.trim() ? val : undefined;
              });
            }}
          />
        </Field>

        <Field label="验收标准">
          <Textarea
            rows={3}
            value={criteriaDraft}
            disabled={readOnly}
            placeholder="每行一条可客观核验的验收标准（可选）"
            onChange={(e) => {
              const val = e.target.value;
              setCriteriaDraft(val);
              const lines = val.split("\n").map((s) => s.trim()).filter(Boolean);
              onUpdateDoc((d) => {
                d.acceptance_criteria = lines.length > 0 ? lines : undefined;
              });
            }}
          />
        </Field>
      </StudioSection>

      <StudioSection title="总编排角色" collapsible={false}>
        <Field label="编排 Agent">
          <Select
            value={orchAgentNorm}
            disabled={readOnly}
            onChange={(e) => {
              const val = e.target.value;
              onUpdateDoc((d) => {
                d.orchestrator = { agent: val || "orchestrator" };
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
            <span className="zf-subtab-count">{inputEntries.length}</span>
          ) : undefined
        }
        action={
          !readOnly ? (
            <Button variant="ghost" size="xs" onClick={handleAddInput}>
              <Plus size={14} strokeWidth={1.6} /> 添加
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
                  onUpdateDoc((d) => {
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
                  onUpdateDoc((d) => {
                    d.inputs = d.inputs ?? {};
                    d.inputs[key] = nextSpec;
                  });
                }}
                onDelete={() => {
                  if (expandedKey === key) setExpandedKey(null);
                  onUpdateDoc((d) => {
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

      <StudioSection title="安全策略" defaultOpen={false}>
        <div className="zf-studio-empty-hint">
          金库只读与原生提问拦截由内核强制启用
        </div>

        <div className="zf-studio-security-list">
          <SwitchRow
            label="禁止原生子代理"
            checked={securityFloor.disallow_native_subagent}
            disabled={readOnly}
            onChange={(checked) => {
              onUpdateDoc((d) => {
                d.security_floor = {
                  ...securityFloor,
                  disallow_native_subagent: checked,
                };
              });
            }}
          />

          <SwitchRow
            label="允许编排者动态改图"
            checked={securityFloor.allow_orchestrator_patch}
            disabled={readOnly}
            onChange={(checked) => {
              onUpdateDoc((d) => {
                d.security_floor = {
                  ...securityFloor,
                  allow_orchestrator_patch: checked,
                };
              });
            }}
          />

          <SwitchRow
            label="改图前人工审批"
            checked={securityFloor.require_approval_for_patch}
            disabled={readOnly || !securityFloor.allow_orchestrator_patch}
            onChange={(checked) => {
              onUpdateDoc((d) => {
                d.security_floor = {
                  ...securityFloor,
                  require_approval_for_patch: checked,
                };
              });
            }}
          />
        </div>
      </StudioSection>
    </div>
  );
}
