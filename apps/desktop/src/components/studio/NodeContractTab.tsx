import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, Plus, Trash2 } from "lucide-react";
import { Button, Field, Input, Select, SwitchRow, Textarea } from "../ui";
import type {
  ArtifactRefOption,
  IsolationMode,
  NodeGate,
  ShellMode,
  StudioConsumeSpec,
  StudioEdgeData,
  StudioNodeData,
  StudioVerifierSpec,
  WriteScope,
} from "./studioModel";
import { StudioSection } from "./StudioSection";

interface Props {
  node: StudioNodeData;
  upstreamArtifactRefs: ArtifactRefOption[];
  readOnly: boolean;
  onMutateNode: (
    fn: (node: StudioNodeData, edges: StudioEdgeData[]) => StudioEdgeData[] | void
  ) => void;
}

const INJECT_LABELS: Record<string, string> = {
  handoff: "交接包",
  summary: "摘要",
  section: "章节",
  full: "全文",
};

const VERIFIER_LABELS: Record<string, string> = {
  artifact_schema: "结构校验",
  slot: "项目槽位",
  non_empty: "非空校验",
  path_scope: "写入范围",
  command: "命令执行",
  plugin_checker: "插件检查",
};

function splitLinesOrComma(raw: string): string[] {
  return raw
    .split(/[\r\n,]+/)
    .map((s) => s.trim())
    .filter(Boolean);
}

/** 节点属性「契约」页签：能力与边界锁、上游输入契约、验证门禁（折叠行式列表，告别多层套盒） */
export function NodeContractTab({
  node,
  upstreamArtifactRefs,
  readOnly,
  onMutateNode,
}: Props) {
  const [expandedConsumeIdx, setExpandedConsumeIdx] = useState<number | null>(null);
  const [expandedVerifyIdx, setExpandedVerifyIdx] = useState<number | null>(null);

  useEffect(() => {
    setExpandedConsumeIdx(null);
    setExpandedVerifyIdx(null);
  }, [node.id]);

  const artifacts = node.artifacts ?? [];
  const consumes = node.consumes ?? [];
  const verifiers = node.verify ?? [];

  const handleAddConsume = () => {
    if (readOnly) return;
    const nextIdx = consumes.length;
    onMutateNode((t) => {
      const list = [...(t.consumes ?? [])];
      list.push({
        from: upstreamArtifactRefs[0]?.ref ?? "",
        inject: "handoff",
      });
      t.consumes = list;
    });
    setExpandedConsumeIdx(nextIdx);
  };

  const handleAddVerifier = () => {
    if (readOnly) return;
    const nextIdx = verifiers.length;
    onMutateNode((t) => {
      const list = [...(t.verify ?? [])];
      let n = list.length + 1;
      while (list.some((v) => v.id === `verify-${n}`)) n += 1;
      list.push({
        id: `verify-${n}`,
        kind: "artifact_schema",
        artifact: artifacts[0]?.name ?? "",
        required: true,
      });
      t.verify = list;
    });
    setExpandedVerifyIdx(nextIdx);
  };

  return (
    <>
      {/* 1. 能力与边界锁 */}
      <StudioSection title="能力与边界" collapsible={false}>
        <div className="zf-form-grid-2">
          <Field label="推进闸门">
            <Select
              aria-label="节点推进闸门"
              value={node.gate ?? "auto"}
              disabled={readOnly}
              onChange={(e) => {
                const val = e.target.value as NodeGate;
                onMutateNode((t) => {
                  t.gate = val === "auto" ? undefined : val;
                });
              }}
            >
              <option value="auto">自动推进</option>
              <option value="orchestrator">编排过目</option>
            </Select>
          </Field>

          <Field label="环境隔离">
            <Select
              aria-label="节点环境隔离策略"
              value={node.capabilities?.isolation ?? ""}
              disabled={readOnly}
              onChange={(e) => {
                const val = e.target.value as IsolationMode | "";
                onMutateNode((t) => {
                  t.capabilities = { ...(t.capabilities ?? {}) };
                  if (val) t.capabilities.isolation = val;
                  else delete t.capabilities.isolation;
                  if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                });
              }}
            >
              <option value="">默认</option>
              <option value="none">无隔离</option>
              <option value="stage_dir">暂存目录</option>
              <option value="git_worktree">Git 工作树</option>
              <option value="sandbox">沙箱</option>
            </Select>
          </Field>
        </div>

        <div className="zf-form-grid-2">
          <Field label="Shell 权限">
            <Select
              aria-label="Shell 权限模式"
              value={node.capabilities?.shell_mode ?? ""}
              disabled={readOnly}
              onChange={(e) => {
                const val = e.target.value as ShellMode | "";
                onMutateNode((t) => {
                  t.capabilities = { ...(t.capabilities ?? {}) };
                  if (val) t.capabilities.shell_mode = val;
                  else delete t.capabilities.shell_mode;
                  if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                });
              }}
            >
              <option value="">继承 Agent</option>
              <option value="none">禁用</option>
              <option value="zf_only">仅 zf CLI</option>
              <option value="readonly">只读命令</option>
              <option value="isolated">隔离目录</option>
              <option value="full">完整 Shell</option>
            </Select>
          </Field>

          <Field label="写入范围">
            <Select
              aria-label="文件写入作用域"
              value={node.capabilities?.write_scope ?? ""}
              disabled={readOnly}
              onChange={(e) => {
                const val = e.target.value as WriteScope | "";
                onMutateNode((t) => {
                  t.capabilities = { ...(t.capabilities ?? {}) };
                  if (val) t.capabilities.write_scope = val;
                  else delete t.capabilities.write_scope;
                  if (val !== "scoped_paths") delete t.capabilities.write_paths;
                  if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                });
              }}
            >
              <option value="">继承 Agent</option>
              <option value="none">禁止写入</option>
              <option value="stage_only">仅暂存区</option>
              <option value="scoped_paths">限定路径</option>
              <option value="isolated">隔离工作区</option>
              <option value="workspace">全工作区</option>
            </Select>
          </Field>
        </div>

        {node.capabilities?.write_scope === "scoped_paths" && (
          <Field label="允许写入路径" hint="每行一个相对路径">
            <Textarea
              rows={2}
              className="zf-mono"
              disabled={readOnly}
              value={(node.capabilities?.write_paths ?? []).join("\n")}
              placeholder={"crates/zf-engine/src\napps/desktop/src"}
              onChange={(e) => {
                const list = splitLinesOrComma(e.target.value);
                onMutateNode((t) => {
                  t.capabilities = { ...(t.capabilities ?? {}) };
                  if (list.length > 0) t.capabilities.write_paths = list;
                  else delete t.capabilities.write_paths;
                });
              }}
            />
          </Field>
        )}

        <div className="zf-form-grid-2">
          <Field label="探索预警次数">
            <Input
              type="number"
              className="zf-mono"
              min={1}
              disabled={readOnly}
              placeholder="12"
              value={
                node.capabilities?.read_budget?.warn_at !== undefined
                  ? String(node.capabilities.read_budget.warn_at)
                  : ""
              }
              onChange={(e) => {
                const raw = e.target.value.trim();
                const num = Number.parseInt(raw, 10);
                onMutateNode((t) => {
                  t.capabilities = { ...(t.capabilities ?? {}) };
                  const rb = { ...(t.capabilities.read_budget ?? {}) };
                  if (!raw || Number.isNaN(num)) delete rb.warn_at;
                  else rb.warn_at = Math.max(1, num);
                  if (Object.keys(rb).length > 0) t.capabilities.read_budget = rb;
                  else delete t.capabilities.read_budget;
                  if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                });
              }}
            />
          </Field>

          <Field label="探索硬上限">
            <Input
              type="number"
              className="zf-mono"
              min={1}
              disabled={readOnly}
              placeholder="20"
              value={
                node.capabilities?.read_budget?.max_tool_calls !== undefined
                  ? String(node.capabilities.read_budget.max_tool_calls)
                  : ""
              }
              onChange={(e) => {
                const raw = e.target.value.trim();
                const num = Number.parseInt(raw, 10);
                onMutateNode((t) => {
                  t.capabilities = { ...(t.capabilities ?? {}) };
                  const rb = { ...(t.capabilities.read_budget ?? {}) };
                  if (!raw || Number.isNaN(num)) delete rb.max_tool_calls;
                  else rb.max_tool_calls = Math.max(1, num);
                  if (Object.keys(rb).length > 0) t.capabilities.read_budget = rb;
                  else delete t.capabilities.read_budget;
                  if (Object.keys(t.capabilities).length === 0) delete t.capabilities;
                });
              }}
            />
          </Field>
        </div>

        <div className="zf-inspector-divider" />

        <Field label="唯一职责">
          <Input
            disabled={readOnly}
            value={node.role_contract?.mission ?? ""}
            placeholder="产出边界（可选）"
            onChange={(e) => {
              const val = e.target.value;
              onMutateNode((t) => {
                const rc = { ...(t.role_contract ?? {}) };
                if (val.trim()) rc.mission = val;
                else delete rc.mission;
                if (Object.keys(rc).length > 0) t.role_contract = rc;
                else delete t.role_contract;
              });
            }}
          />
        </Field>

        <Field label="禁止事项" hint="每行一条">
          <Textarea
            rows={2}
            disabled={readOnly}
            value={(node.role_contract?.forbidden ?? []).join("\n")}
            placeholder={"禁止修改下游代码\n禁止绕过人工审核"}
            onChange={(e) => {
              const list = e.target.value
                .split(/\r?\n/)
                .map((s) => s.trim())
                .filter(Boolean);
              onMutateNode((t) => {
                const rc = { ...(t.role_contract ?? {}) };
                if (list.length > 0) rc.forbidden = list;
                else delete rc.forbidden;
                if (Object.keys(rc).length > 0) t.role_contract = rc;
                else delete t.role_contract;
              });
            }}
          />
        </Field>
      </StudioSection>

      {/* 2. 上游输入契约（折叠行式） */}
      <StudioSection
        title="上游输入"
        badge={
          consumes.length > 0 ? (
            <span className="zf-subtab-count zf-tabular">{consumes.length}</span>
          ) : undefined
        }
        defaultOpen={consumes.length > 0}
        action={
          !readOnly ? (
            <Button variant="ghost" size="xs" onClick={handleAddConsume}>
              <Plus size={14} strokeWidth={1.5} /> 添加
            </Button>
          ) : undefined
        }
      >
        {consumes.length === 0 ? (
          <div className="zf-studio-empty-hint">默认自动注入上游交接摘要</div>
        ) : (
          <div className="zf-compact-list">
            {consumes.map((item, idx) => {
              const isOpen = expandedConsumeIdx === idx;
              const hasRefMatch = upstreamArtifactRefs.some((r) => r.ref === item.from);
              return (
                <div key={idx} className="zf-compact-item">
                  <div className="zf-compact-item-head">
                    <button
                      type="button"
                      className="zf-compact-item-toggle"
                      aria-expanded={isOpen}
                      onClick={() =>
                        setExpandedConsumeIdx((prev) => (prev === idx ? null : idx))
                      }
                    >
                      {isOpen ? (
                        <ChevronDown size={14} strokeWidth={1.5} />
                      ) : (
                        <ChevronRight size={14} strokeWidth={1.5} />
                      )}
                      <span className="zf-compact-item-name zf-mono">
                        {item.from || "未指定"}
                      </span>
                      <span className="zf-compact-item-meta">
                        {INJECT_LABELS[item.inject ?? "handoff"] ?? item.inject}
                      </span>
                      {item.optional && <span className="zf-compact-item-tag">可选</span>}
                    </button>
                    {!readOnly && (
                      <button
                        type="button"
                        className="zf-compact-item-del"
                        aria-label="删除上游输入"
                        onClick={() => {
                          if (expandedConsumeIdx === idx) setExpandedConsumeIdx(null);
                          onMutateNode((t) => {
                            const list = (t.consumes ?? []).filter((_, i) => i !== idx);
                            if (list.length > 0) t.consumes = list;
                            else delete t.consumes;
                          });
                        }}
                      >
                        <Trash2 size={14} strokeWidth={1.5} />
                      </button>
                    )}
                  </div>

                  {isOpen && (
                    <div className="zf-compact-item-body">
                      <div className="zf-form-grid-2">
                        <Field label="快捷选择">
                          <Select
                            aria-label={`选择上游交付件 ${idx + 1}`}
                            value={hasRefMatch ? item.from : ""}
                            disabled={readOnly}
                            onChange={(e) => {
                              const val = e.target.value;
                              if (!val) return;
                              onMutateNode((t) => {
                                const list = [...(t.consumes ?? [])];
                                if (list[idx]) list[idx] = { ...list[idx], from: val };
                                t.consumes = list;
                              });
                            }}
                          >
                            <option value="">手动输入</option>
                            {upstreamArtifactRefs.map((r) => (
                              <option key={r.ref} value={r.ref}>
                                {r.nodeName} · {r.artifactName}
                              </option>
                            ))}
                          </Select>
                        </Field>
                        <Field label="注入粒度">
                          <Select
                            aria-label={`注入粒度 ${idx + 1}`}
                            value={item.inject ?? "handoff"}
                            disabled={readOnly}
                            onChange={(e) => {
                              const val = e.target.value as NonNullable<StudioConsumeSpec["inject"]>;
                              onMutateNode((t) => {
                                const list = [...(t.consumes ?? [])];
                                if (!list[idx]) return;
                                const next: StudioConsumeSpec = { ...list[idx], inject: val };
                                if (val !== "section") delete next.section;
                                list[idx] = next;
                                t.consumes = list;
                              });
                            }}
                          >
                            <option value="handoff">交接包</option>
                            <option value="summary">摘要</option>
                            <option value="section">指定章节</option>
                            <option value="full">全文</option>
                          </Select>
                        </Field>
                      </div>

                      <Field label="产物引用">
                        <Input
                          className="zf-mono"
                          disabled={readOnly}
                          value={item.from}
                          placeholder="node_id.artifact_name"
                          onChange={(e) => {
                            const val = e.target.value;
                            onMutateNode((t) => {
                              const list = [...(t.consumes ?? [])];
                              if (list[idx]) list[idx] = { ...list[idx], from: val };
                              t.consumes = list;
                            });
                          }}
                        />
                      </Field>

                      {item.inject === "section" && (
                        <Field label="章节名称">
                          <Input
                            disabled={readOnly}
                            value={item.section ?? ""}
                            placeholder="接口设计"
                            onChange={(e) => {
                              const val = e.target.value;
                              onMutateNode((t) => {
                                const list = [...(t.consumes ?? [])];
                                if (!list[idx]) return;
                                const next: StudioConsumeSpec = { ...list[idx] };
                                if (val.trim()) next.section = val;
                                else delete next.section;
                                list[idx] = next;
                                t.consumes = list;
                              });
                            }}
                          />
                        </Field>
                      )}

                      <SwitchRow
                        label="可选输入"
                        checked={Boolean(item.optional)}
                        disabled={readOnly}
                        onChange={(opt) =>
                          onMutateNode((t) => {
                            const list = [...(t.consumes ?? [])];
                            if (!list[idx]) return;
                            const next: StudioConsumeSpec = { ...list[idx] };
                            if (opt) next.optional = true;
                            else delete next.optional;
                            list[idx] = next;
                            t.consumes = list;
                          })
                        }
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </StudioSection>

      {/* 3. 验证门禁（折叠行式） */}
      <StudioSection
        title="验证门禁"
        badge={
          verifiers.length > 0 ? (
            <span className="zf-subtab-count zf-tabular">{verifiers.length}</span>
          ) : undefined
        }
        defaultOpen={verifiers.length > 0}
        action={
          !readOnly ? (
            <Button variant="ghost" size="xs" onClick={handleAddVerifier}>
              <Plus size={14} strokeWidth={1.5} /> 添加
            </Button>
          ) : undefined
        }
      >
        {verifiers.length === 0 ? (
          <div className="zf-studio-empty-hint">暂无验证门禁</div>
        ) : (
          <div className="zf-compact-list">
            {verifiers.map((ver, idx) => {
              const isOpen = expandedVerifyIdx === idx;
              const artifactName = typeof ver.artifact === "string" ? ver.artifact : "";
              const updateVerifier = (
                patch: (cur: StudioVerifierSpec) => StudioVerifierSpec
              ) => {
                onMutateNode((t) => {
                  const list = [...(t.verify ?? [])];
                  if (!list[idx]) return;
                  list[idx] = patch({ ...list[idx] });
                  t.verify = list;
                });
              };

              return (
                <div key={idx} className="zf-compact-item">
                  <div className="zf-compact-item-head">
                    <button
                      type="button"
                      className="zf-compact-item-toggle"
                      aria-expanded={isOpen}
                      onClick={() =>
                        setExpandedVerifyIdx((prev) => (prev === idx ? null : idx))
                      }
                    >
                      {isOpen ? (
                        <ChevronDown size={14} strokeWidth={1.5} />
                      ) : (
                        <ChevronRight size={14} strokeWidth={1.5} />
                      )}
                      <span className="zf-compact-item-name zf-mono">
                        {ver.id || `verify-${idx + 1}`}
                      </span>
                      <span className="zf-compact-item-meta">
                        {VERIFIER_LABELS[ver.kind] ?? ver.kind}
                      </span>
                      {ver.required !== false && (
                        <span className="zf-compact-item-tag">必填</span>
                      )}
                    </button>
                    {!readOnly && (
                      <button
                        type="button"
                        className="zf-compact-item-del"
                        aria-label="删除验证门禁"
                        onClick={() => {
                          if (expandedVerifyIdx === idx) setExpandedVerifyIdx(null);
                          onMutateNode((t) => {
                            const list = (t.verify ?? []).filter((_, i) => i !== idx);
                            if (list.length > 0) t.verify = list;
                            else delete t.verify;
                          });
                        }}
                      >
                        <Trash2 size={14} strokeWidth={1.5} />
                      </button>
                    )}
                  </div>

                  {isOpen && (
                    <div className="zf-compact-item-body">
                      <div className="zf-form-grid-2">
                        <Field label="门禁 ID">
                          <Input
                            className="zf-mono"
                            disabled={readOnly}
                            value={ver.id}
                            aria-label={`门禁 ID ${idx + 1}`}
                            placeholder="verify-id"
                            onChange={(e) =>
                              updateVerifier((cur) => ({ ...cur, id: e.target.value }))
                            }
                          />
                        </Field>
                        <Field label="校验类型">
                          <Select
                            aria-label={`校验类型 ${idx + 1}`}
                            value={ver.kind}
                            disabled={readOnly}
                            onChange={(e) => {
                              const nextKind = e.target.value;
                              updateVerifier((cur) => {
                                const base: StudioVerifierSpec = {
                                  id: cur.id,
                                  name: cur.name,
                                  kind: nextKind,
                                  required: cur.required !== false,
                                };
                                if (nextKind === "artifact_schema" || nextKind === "non_empty") {
                                  base.artifact = artifacts[0]?.name ?? "";
                                } else if (nextKind === "slot") {
                                  base.slot = "test";
                                  base.required_if_missing = false;
                                } else if (nextKind === "command") {
                                  base.command = "";
                                } else if (nextKind === "plugin_checker") {
                                  base.plugin = "zf.checker.builtin";
                                } else if (nextKind === "path_scope") {
                                  base.allowed_paths = [];
                                }
                                return base;
                              });
                            }}
                          >
                            <option value="artifact_schema">结构校验</option>
                            <option value="slot">项目槽位</option>
                            <option value="non_empty">非空校验</option>
                            <option value="path_scope">写入范围</option>
                            <option value="command">命令执行</option>
                            <option value="plugin_checker">插件检查器</option>
                          </Select>
                        </Field>
                      </div>

                      {ver.kind === "artifact_schema" && (
                        <>
                          <Field label="目标交付件">
                            <Input
                              className="zf-mono"
                              disabled={readOnly}
                              value={artifactName}
                              placeholder={artifacts[0]?.name || "spec"}
                              onChange={(e) =>
                                updateVerifier((cur) => ({ ...cur, artifact: e.target.value }))
                              }
                            />
                          </Field>
                          <Field label="必填标题" hint="每行一条">
                            <Textarea
                              rows={2}
                              disabled={readOnly}
                              value={(Array.isArray(ver.required_headings)
                                ? ver.required_headings
                                : []
                              ).join("\n")}
                              placeholder={"背景\n方案\n验收标准"}
                              onChange={(e) => {
                                const list = splitLinesOrComma(e.target.value);
                                updateVerifier((cur) => {
                                  const next = { ...cur };
                                  if (list.length > 0) next.required_headings = list;
                                  else delete next.required_headings;
                                  return next;
                                });
                              }}
                            />
                          </Field>
                          <Field label="必填字段" hint="逗号分隔">
                            <Input
                              className="zf-mono"
                              disabled={readOnly}
                              value={(Array.isArray(ver.required_fields)
                                ? ver.required_fields
                                : []
                              ).join(", ")}
                              placeholder="summary, conclusion"
                              onChange={(e) => {
                                const list = splitLinesOrComma(e.target.value);
                                updateVerifier((cur) => {
                                  const next = { ...cur };
                                  if (list.length > 0) next.required_fields = list;
                                  else delete next.required_fields;
                                  return next;
                                });
                              }}
                            />
                          </Field>
                        </>
                      )}

                      {ver.kind === "slot" && (
                        <>
                          <Field label="验证槽位名">
                            <Input
                              className="zf-mono"
                              disabled={readOnly}
                              value={typeof ver.slot === "string" ? ver.slot : ""}
                              placeholder="test / lint"
                              onChange={(e) =>
                                updateVerifier((cur) => ({ ...cur, slot: e.target.value }))
                              }
                            />
                          </Field>
                          <SwitchRow
                            label="槽位缺失时判失败"
                            checked={Boolean(ver.required_if_missing)}
                            disabled={readOnly}
                            onChange={(val) =>
                              updateVerifier((cur) => ({ ...cur, required_if_missing: val }))
                            }
                          />
                        </>
                      )}

                      {ver.kind === "non_empty" && (
                        <div className="zf-form-grid-2">
                          <Field label="目标交付件">
                            <Input
                              className="zf-mono"
                              disabled={readOnly}
                              value={artifactName}
                              placeholder={artifacts[0]?.name || "spec"}
                              onChange={(e) =>
                                updateVerifier((cur) => ({ ...cur, artifact: e.target.value }))
                              }
                            />
                          </Field>
                          <Field label="最小字节数">
                            <Input
                              type="number"
                              className="zf-mono"
                              min={1}
                              disabled={readOnly}
                              value={typeof ver.min_bytes === "number" ? String(ver.min_bytes) : ""}
                              placeholder="1"
                              onChange={(e) => {
                                const raw = e.target.value.trim();
                                const num = Number.parseInt(raw, 10);
                                updateVerifier((cur) => {
                                  const next = { ...cur };
                                  if (!raw || Number.isNaN(num)) delete next.min_bytes;
                                  else next.min_bytes = Math.max(1, num);
                                  return next;
                                });
                              }}
                            />
                          </Field>
                        </div>
                      )}

                      {ver.kind === "path_scope" && (
                        <Field label="允许写入路径" hint="留空复用能力锁">
                          <Textarea
                            rows={2}
                            className="zf-mono"
                            disabled={readOnly}
                            value={(Array.isArray(ver.allowed_paths)
                              ? ver.allowed_paths
                              : []
                            ).join("\n")}
                            placeholder={"src/\ntests/"}
                            onChange={(e) => {
                              const list = splitLinesOrComma(e.target.value);
                              updateVerifier((cur) => ({ ...cur, allowed_paths: list }));
                            }}
                          />
                        </Field>
                      )}

                      {ver.kind === "command" && (
                        <div className="zf-form-grid-2">
                          <Field label="校验命令">
                            <Input
                              className="zf-mono"
                              disabled={readOnly}
                              value={typeof ver.command === "string" ? ver.command : ""}
                              placeholder="cargo test"
                              onChange={(e) =>
                                updateVerifier((cur) => ({ ...cur, command: e.target.value }))
                              }
                            />
                          </Field>
                          <Field label="超时（秒）">
                            <Input
                              type="number"
                              className="zf-mono"
                              min={1}
                              max={600}
                              disabled={readOnly}
                              value={
                                typeof ver.timeout_secs === "number"
                                  ? String(ver.timeout_secs)
                                  : ""
                              }
                              placeholder="120"
                              onChange={(e) => {
                                const raw = e.target.value.trim();
                                const num = Number.parseInt(raw, 10);
                                updateVerifier((cur) => {
                                  const next = { ...cur };
                                  if (!raw || Number.isNaN(num)) delete next.timeout_secs;
                                  else next.timeout_secs = Math.max(1, Math.min(600, num));
                                  return next;
                                });
                              }}
                            />
                          </Field>
                        </div>
                      )}

                      {ver.kind === "plugin_checker" && (
                        <>
                          <Field label="Checker 插件" hint="填 * 调用全部">
                            <Input
                              className="zf-mono"
                              disabled={readOnly}
                              value={typeof ver.plugin === "string" ? ver.plugin : ""}
                              placeholder="zf.checker.builtin"
                              onChange={(e) =>
                                updateVerifier((cur) => ({ ...cur, plugin: e.target.value }))
                              }
                            />
                          </Field>
                          <div className="zf-form-grid-2">
                            <Field label="指定交付件">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={artifactName}
                                placeholder="全部"
                                onChange={(e) => {
                                  const val = e.target.value.trim();
                                  updateVerifier((cur) => {
                                    const next = { ...cur };
                                    if (val) next.artifact = val;
                                    else delete next.artifact;
                                    return next;
                                  });
                                }}
                              />
                            </Field>
                            <Field label="规则名">
                              <Input
                                className="zf-mono"
                                disabled={readOnly}
                                value={typeof ver.rule === "string" ? ver.rule : ""}
                                placeholder="可选"
                                onChange={(e) => {
                                  const val = e.target.value.trim();
                                  updateVerifier((cur) => {
                                    const next = { ...cur };
                                    if (val) next.rule = val;
                                    else delete next.rule;
                                    return next;
                                  });
                                }}
                              />
                            </Field>
                          </div>
                        </>
                      )}

                      <SwitchRow
                        label="强制通过"
                        checked={ver.required !== false}
                        disabled={readOnly}
                        onChange={(req) => updateVerifier((cur) => ({ ...cur, required: req }))}
                      />
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        )}
      </StudioSection>
    </>
  );
}
