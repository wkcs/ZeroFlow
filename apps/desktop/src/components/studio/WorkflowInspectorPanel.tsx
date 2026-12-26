import { useEffect, useState } from "react";
import {
  Bot,
  FileInput,
  Info,
  Lock,
  Plus,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import type { AgentProfile, RuntimeView } from "../../types";
import { Badge, Button, Field, Input, Select, Textarea } from "../ui";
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
  onRenameKey,
  onUpdate,
  onDelete,
}: {
  paramKey: string;
  spec: StudioInputSpec;
  existingKeys: string[];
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
  const keyValid = trimmedKey.length > 0 && /^[a-zA-Z_][a-zA-Z0-9_-]{0,63}$/.test(trimmedKey) && !keyDuplicate;

  const commitKey = () => {
    if (!keyChanged) return;
    if (keyValid) {
      onRenameKey(paramKey, trimmedKey);
    } else {
      setKeyDraft(paramKey);
    }
  };

  const defaultStr = formatDefaultInput(spec);

  return (
    <div className="zf-studio-subcard">
      <div className="zf-studio-subcard-row">
        <Field
          label="键名 (key)"
          hint={
            !keyValid
              ? keyDuplicate
                ? "参数名重复"
                : "字母/下划线开头"
              : undefined
          }
        >
          <Input
            className="zf-mono"
            value={keyDraft}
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
        <Field label="类型 (type)">
          <Select
            value={spec.type || "string"}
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

      <div className="zf-studio-subcard-row">
        <Field label="显示标签 (label)">
          <Input
            value={spec.label ?? ""}
            placeholder="可选，如：原始需求描述"
            onChange={(e) =>
              onUpdate({
                ...spec,
                label: e.target.value || undefined,
              })
            }
          />
        </Field>

        <Field label="默认值 (default)">
          {spec.type === "boolean" ? (
            <Select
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
              className={spec.type === "number" || spec.type === "json" ? "zf-mono" : undefined}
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

      <div className="zf-studio-subcard-foot">
        <label className="zf-studio-check-label">
          <input
            type="checkbox"
            checked={Boolean(spec.required)}
            onChange={(e) =>
              onUpdate({
                ...spec,
                required: e.target.checked || undefined,
              })
            }
          />
          <span>必填参数 (required)</span>
        </label>
        <Button
          variant="ghost"
          size="xs"
          title="删除参数"
          onClick={onDelete}
          style={{ color: "var(--zf-err-fg)" }}
        >
          <Trash2 size={12} /> 删除
        </Button>
      </div>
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
  onRequestFork,
  onUpdateDoc,
}: Props) {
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
    onUpdateDoc((d) => {
      d.inputs = d.inputs ?? {};
      let candidate = "param_1";
      let n = Object.keys(d.inputs).length + 1;
      while (d.inputs[candidate]) {
        candidate = `param_${n}`;
        n += 1;
      }
      d.inputs[candidate] = {
        type: "string",
        required: false,
      };
    });
  };

  return (
    <div className="zf-studio-inspector-stack">
      {(isBuiltinWorkflow || readOnly) && (
        <div className="zf-studio-builtin-notice" style={{ flexDirection: "column", alignItems: "flex-start", gap: 8 }}>
          <div style={{ display: "flex", alignItems: "flex-start", gap: 6 }}>
            <Lock size={13} className="zf-studio-builtin-notice-icon" />
            <span>
              当前工作流来自资产插件{" "}
              <code className="zf-inline-code">{pluginLabel || doc.id}</code>
              ，为只读模式，不可直接编辑；如需定制，请先派生为自定义工作流副本。
            </span>
          </div>
          {onRequestFork && (
            <Button variant="secondary" size="xs" onClick={onRequestFork}>
              派生为自定义副本
            </Button>
          )}
        </div>
      )}
      <fieldset
        disabled={readOnly}
        style={{ border: "none", padding: 0, margin: 0, minWidth: 0, display: "flex", flexDirection: "column", gap: 10 }}
      >
      <StudioSection title="基本信息" icon={<Info size={12} />} defaultOpen>
        <Field label="工作流名称 (name)">
          <Input
            value={doc.name ?? ""}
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
            label="工作流 ID (id)"
            hint={!idValid ? "小写字母开头，仅含 a-z/0-9/-/ _" : undefined}
          >
            <Input
              className="zf-mono"
              value={doc.id ?? ""}
              placeholder="my-workflow"
              onChange={(e) => {
                const val = e.target.value.trim();
                onUpdateDoc((d) => {
                  d.id = val;
                });
              }}
            />
          </Field>

          <Field label="版本 (version)">
            <Input
              className="zf-mono"
              value={doc.version ?? ""}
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

        <Field label="描述 (description)">
          <Textarea
            rows={2}
            value={doc.description ?? ""}
            placeholder="描述该工作流的适用场景与阶段目标（可选）"
            onChange={(e) => {
              const val = e.target.value;
              onUpdateDoc((d) => {
                d.description = val.trim() ? val : undefined;
              });
            }}
          />
        </Field>
      </StudioSection>

      <StudioSection
        title="总编排 Agent"
        icon={<Bot size={12} />}
        badge={
          orchAgentNorm ? (
            <Badge variant="neutral" mono>
              {orchAgentNorm}
            </Badge>
          ) : undefined
        }
        defaultOpen
      >
        <Field label="编排 Agent (orchestrator.agent)">
          <Select
            value={orchAgentNorm}
            onChange={(e) => {
              const val = e.target.value;
              onUpdateDoc((d) => {
                d.orchestrator = { agent: val || "orchestrator" };
              });
            }}
          >
            {orchAgentNorm && !agents.some((a) => a.id === orchAgentNorm) && (
              <option value={orchAgentNorm}>{orchAgentNorm}（未在本地定义）</option>
            )}
            {sortedAgents.map((a) => (
              <option key={a.id} value={a.id}>
                {a.name} ({a.id})
                {a.role_kind === "orchestrator" ? " · 编排" : ""}
              </option>
            ))}
          </Select>
        </Field>

        <AgentInheritanceSummary
          agentRef={orchAgentNorm}
          agents={agents}
          runtimeConfigs={runtimeConfigs}
          roleHint="工作流不单独配置 Runtime、模型、思考等级、Skills、MCP、CLI、Hooks、环境变量与提示词，以上均跟随所选编排 Agent 与各节点 Agent。"
        />
      </StudioSection>

      <StudioSection
        title="输入参数 (inputs)"
        icon={<FileInput size={12} />}
        badge={
          inputEntries.length > 0 ? (
            <Badge variant="neutral" className="zf-tabular">
              {inputEntries.length}
            </Badge>
          ) : undefined
        }
        action={
          <Button variant="ghost" size="xs" onClick={handleAddInput}>
            <Plus size={12} /> 添加
          </Button>
        }
        defaultOpen={inputEntries.length > 0}
      >
        {inputEntries.length === 0 ? (
          <div className="zf-studio-empty-hint">
            尚未声明工作流输入参数。点击右上角「添加」定义启动表单参数（如 requirement、target_branch）。
          </div>
        ) : (
          <div className="zf-studio-subcard-list">
            {inputEntries.map(([key, spec]) => (
              <WorkflowInputRow
                key={key}
                paramKey={key}
                spec={spec}
                existingKeys={existingInputKeys}
                onRenameKey={(oldKey, newKey) => {
                  onUpdateDoc((d) => {
                    if (!d.inputs || !d.inputs[oldKey] || d.inputs[newKey]) return;
                    const nextInputs: Record<string, StudioInputSpec> = {};
                    for (const [k, v] of Object.entries(d.inputs)) {
                      nextInputs[k === oldKey ? newKey : k] = v;
                    }
                    d.inputs = nextInputs;
                  });
                }}
                onUpdate={(nextSpec) => {
                  onUpdateDoc((d) => {
                    d.inputs = d.inputs ?? {};
                    d.inputs[key] = nextSpec;
                  });
                }}
                onDelete={() => {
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

      <StudioSection
        title="安全基线 (security_floor)"
        icon={<ShieldCheck size={12} />}
        badge={
          securityFloor.allow_orchestrator_patch || securityFloor.disallow_native_subagent ? (
            <Badge variant="info">已自定义</Badge>
          ) : (
            <Badge variant="ok">默认</Badge>
          )
        }
        defaultOpen={false}
      >
        <div className="zf-studio-security-list">
          <div className="zf-studio-security-locked">
            <span className="zf-studio-security-locked-label">
              <Lock size={11} style={{ color: "var(--zf-ok)" }} />
              <span>只读 .zeroflow 金库</span>
              <code className="zf-inline-code">readonly_zeroflow</code>
            </span>
            <Badge variant="ok">强制开启</Badge>
          </div>

          <div className="zf-studio-security-locked">
            <span className="zf-studio-security-locked-label">
              <Lock size={11} style={{ color: "var(--zf-ok)" }} />
              <span>禁止原生提问工具</span>
              <code className="zf-inline-code">disallow_native_ask</code>
            </span>
            <Badge variant="ok">强制开启</Badge>
          </div>

          <label className="zf-studio-check-label">
            <input
              type="checkbox"
              checked={securityFloor.disallow_native_subagent}
              onChange={(e) => {
                const checked = e.target.checked;
                onUpdateDoc((d) => {
                  d.security_floor = {
                    ...securityFloor,
                    disallow_native_subagent: checked,
                  };
                });
              }}
            />
            <span>
              禁止原生子代理 (<code className="zf-inline-code">disallow_native_subagent</code>)
            </span>
          </label>

          <label className="zf-studio-check-label">
            <input
              type="checkbox"
              checked={securityFloor.allow_orchestrator_patch}
              onChange={(e) => {
                const checked = e.target.checked;
                onUpdateDoc((d) => {
                  d.security_floor = {
                    ...securityFloor,
                    allow_orchestrator_patch: checked,
                  };
                });
              }}
            />
            <span>
              允许编排者动态补丁图 (<code className="zf-inline-code">allow_orchestrator_patch</code>)
            </span>
          </label>

          <label className="zf-studio-check-label">
            <input
              type="checkbox"
              checked={securityFloor.require_approval_for_patch}
              disabled={!securityFloor.allow_orchestrator_patch}
              onChange={(e) => {
                const checked = e.target.checked;
                onUpdateDoc((d) => {
                  d.security_floor = {
                    ...securityFloor,
                    require_approval_for_patch: checked,
                  };
                });
              }}
            />
            <span>
              动态补丁前需人工审批 (<code className="zf-inline-code">require_approval_for_patch</code>)
            </span>
          </label>
        </div>
      </StudioSection>
      </fieldset>
    </div>
  );
}
