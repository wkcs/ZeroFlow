import { useEffect, useMemo, useState } from "react";
import yaml from "js-yaml";
import { ChevronDown, ChevronRight } from "lucide-react";
import type { StudioInputSpec, StudioWorkflowDoc } from "../studio/studioModel";
import { Field, Input, Select, Textarea } from "../ui";

export interface ParsedWorkflowInputField {
  key: string;
  spec: StudioInputSpec;
}

export function extractWorkflowInputs(workflowYaml: string | null | undefined): ParsedWorkflowInputField[] {
  if (!workflowYaml) return [];
  try {
    const parsed = yaml.load(workflowYaml) as StudioWorkflowDoc | null;
    if (!parsed || typeof parsed !== "object" || !parsed.inputs) return [];
    return Object.entries(parsed.inputs)
      .filter(([, spec]) => Boolean(spec && typeof spec === "object"))
      .map(([key, spec]) => ({ key, spec }));
  } catch {
    return [];
  }
}

export function buildDefaultInputValues(
  fields: ParsedWorkflowInputField[]
): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const { key, spec } of fields) {
    if (spec.default !== undefined && spec.default !== null) {
      out[key] = spec.default;
    } else if (spec.type === "boolean") {
      out[key] = false;
    } else {
      out[key] = "";
    }
  }
  return out;
}

export function serializeLaunchInputs(
  fields: ParsedWorkflowInputField[],
  values: Record<string, unknown>
): Record<string, unknown> {
  if (fields.length === 0) {
    const req = typeof values.requirement === "string" ? values.requirement.trim() : "";
    return req ? { requirement: req } : {};
  }
  const result: Record<string, unknown> = {};
  for (const { key, spec } of fields) {
    const raw = values[key];
    if (spec.type === "boolean") {
      result[key] = Boolean(raw);
    } else if (spec.type === "number") {
      if (raw !== "" && raw !== undefined && raw !== null) {
        const num = Number(raw);
        result[key] = Number.isNaN(num) ? raw : num;
      }
    } else if (spec.type === "json") {
      if (typeof raw === "string" && raw.trim()) {
        try {
          result[key] = JSON.parse(raw);
        } catch {
          result[key] = raw;
        }
      } else if (raw !== undefined && raw !== "") {
        result[key] = raw;
      }
    } else if (typeof raw === "string") {
      if (raw.trim()) result[key] = raw.trim();
    } else if (raw !== undefined && raw !== null) {
      result[key] = raw;
    }
  }
  return result;
}

interface Props {
  workflowYaml: string | null;
  values: Record<string, unknown>;
  onChangeValues: (next: Record<string, unknown>) => void;
  customFlowId: string;
  onChangeCustomFlowId: (val: string) => void;
  compact?: boolean;
}

export function FlowLaunchForm({
  workflowYaml,
  values,
  onChangeValues,
  customFlowId,
  onChangeCustomFlowId,
  compact = false,
}: Props) {
  const fields = useMemo(() => extractWorkflowInputs(workflowYaml), [workflowYaml]);
  const [showAdvanced, setShowAdvanced] = useState(false);

  useEffect(() => {
    if (fields.length === 0) return;
    const defaults = buildDefaultInputValues(fields);
    let needsInit = false;
    const merged: Record<string, unknown> = { ...values };
    for (const [k, v] of Object.entries(defaults)) {
      if (merged[k] === undefined) {
        merged[k] = v;
        needsInit = true;
      }
    }
    if (needsInit) {
      onChangeValues(merged);
    }
  }, [fields]);

  const setField = (key: string, val: unknown) => {
    onChangeValues({ ...values, [key]: val });
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: compact ? 10 : 12 }}>
      {fields.length === 0 ? (
        <Field label="任务说明（可选）">
          <Textarea
            rows={compact ? 3 : 4}
            placeholder="输入本次工程工作流的原始需求或目标（也可进入后直接向编排 Agent 发送）"
            value={typeof values.requirement === "string" ? values.requirement : ""}
            onChange={(e) => setField("requirement", e.target.value)}
          />
        </Field>
      ) : (
        fields.map(({ key, spec }) => {
          const label = spec.label?.trim() || key;
          const val = values[key];
          const hint = spec.required ? "必填" : "可选";

          if (spec.type === "boolean") {
            return (
              <Field key={key} label={label} hint={hint}>
                <Select
                  value={val === true ? "true" : "false"}
                  onChange={(e) => setField(key, e.target.value === "true")}
                >
                  <option value="true">开启 (true)</option>
                  <option value="false">关闭 (false)</option>
                </Select>
              </Field>
            );
          }

          if (spec.type === "markdown" || spec.type === "json") {
            const textVal =
              typeof val === "string"
                ? val
                : val !== undefined && val !== null
                ? JSON.stringify(val, null, 2)
                : "";
            return (
              <Field key={key} label={label} hint={hint}>
                <Textarea
                  rows={compact ? 3 : 4}
                  className={spec.type === "json" ? "zf-mono" : undefined}
                  placeholder={
                    spec.type === "json"
                      ? '{ "key": "value" }'
                      : `填写 ${label}（支持 Markdown）...`
                  }
                  value={textVal}
                  onChange={(e) => setField(key, e.target.value)}
                />
              </Field>
            );
          }

          return (
            <Field key={key} label={label} hint={hint}>
              <Input
                type={spec.type === "number" ? "number" : "text"}
                className={spec.type === "number" ? "zf-mono" : undefined}
                placeholder={
                  spec.default !== undefined && spec.default !== null
                    ? String(spec.default)
                    : `输入 ${label}`
                }
                value={val !== undefined && val !== null ? String(val) : ""}
                onChange={(e) => setField(key, e.target.value)}
              />
            </Field>
          );
        })
      )}

      <div>
        <button
          type="button"
          className="zf-inline-disclosure-btn"
          onClick={() => setShowAdvanced((prev) => !prev)}
        >
          {showAdvanced ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
          <span>高级启动选项（自定义会话 ID）</span>
        </button>

        {showAdvanced && (
          <div style={{ marginTop: 8 }}>
            <Field label="会话 ID（可选）" hint="留空由引擎自动生成语义化 ID">
              <Input
                className="zf-mono"
                placeholder="例如：feat-payment-idempotency"
                value={customFlowId}
                onChange={(e) => onChangeCustomFlowId(e.target.value)}
              />
            </Field>
          </div>
        )}
      </div>
    </div>
  );
}
