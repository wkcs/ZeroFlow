import yaml from "js-yaml";
import type {
  AgentHookConfig,
  AgentProfile,
  MarketEntry,
  NodeKind,
  OutputKind,
  OutputPortSpec,
} from "../../types";
import type { EdgeRoute, LayoutDirection, LayoutJsonV1, Point } from "./canvas/types";

export type WorktreeMode = "inherit" | "isolated" | "none";
export type JoinPolicy = "all_success" | "fail_fast" | "allow_partial_success";
export type WorkflowInputType = "markdown" | "string" | "number" | "boolean" | "json";
export type ArtifactType = "markdown" | "code" | "data" | "binary";
export type OrchestrationMode = "deterministic" | "supervised" | "autonomous";
export type NodeGate = "auto" | "orchestrator";
export type ShellMode = "none" | "zf_only" | "readonly" | "isolated" | "full";
export type WriteScope = "none" | "stage_only" | "scoped_paths" | "isolated" | "workspace";
export type IsolationMode = "none" | "stage_dir" | "git_worktree" | "sandbox";

export interface StudioReadBudget {
  warn_at?: number;
  max_tool_calls?: number;
}

export interface StudioCapabilityProfile {
  shell_mode?: ShellMode;
  write_scope?: WriteScope;
  write_paths?: string[];
  read_budget?: StudioReadBudget;
  disallow_native_subagent?: boolean;
  isolation?: IsolationMode;
}

export interface StudioRoleContract {
  mission?: string;
  forbidden?: string[];
}

export interface StudioConsumeSpec {
  from: string;
  inject?: "handoff" | "summary" | "section" | "full";
  section?: string;
  optional?: boolean;
}

export interface StudioVerifierSpec {
  id: string;
  name?: string;
  kind: string;
  required?: boolean;
  artifact?: string;
  required_headings?: string[];
  required_fields?: string[];
  slot?: string;
  required_if_missing?: boolean;
  min_bytes?: number;
  allowed_paths?: string[];
  command?: string;
  timeout_secs?: number;
  cwd?: string;
  expect_exit_code?: number;
  plugin?: string;
  rule?: string;
  config?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface StudioInputSpec {
  type: WorkflowInputType | string;
  required?: boolean;
  label?: string;
  default?: unknown;
}

export type StudioReminderTrigger = "always" | "recovery_only";

export interface StudioSessionReminder {
  title?: string;
  content: string;
  when?: StudioReminderTrigger;
  roles?: string[];
  nodes?: string[];
}

export interface StudioSharedConfig {
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  skills?: string[];
  mcp?: string[];
  hooks?: string[];
  custom_hooks?: AgentHookConfig[];
  env?: Record<string, string>;
  // 历史废弃字段（仅用于加载后清理剥离）
  cli?: string[];
}

export interface StudioSecurityFloor {
  readonly_zeroflow?: boolean;
  disallow_native_subagent?: boolean;
  disallow_native_ask?: boolean;
  allow_orchestrator_patch?: boolean;
  require_approval_for_patch?: boolean;
  protect_secrets?: boolean;
  forbidden_write_paths?: string[];
}

export interface StudioOrchestratorSpec {
  agent: string;
  allow_live_patch?: boolean;
  // Legacy / forbidden fields kept optional only for stripping on load/edit/publish
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  extra_prompt?: string;
}

export interface StudioArtifact {
  name: string;
  type: ArtifactType;
  description?: string;
  template?: string;
  path: string;
  required?: boolean;
  review_required?: boolean;
}

export interface StudioReviewGate {
  artifacts: string[];
  required: boolean;
  title?: string;
  checklist?: string[];
}

export interface StudioFailurePolicy {
  rework_to?: string;
  max_reworks?: number;
  escalation_after?: number;
  escalation_model?: string;
  strategy?: string;
}

export interface StudioDynamicConstraints {
  max_nodes?: number;
  max_concurrency?: number;
  require_acyclic?: boolean;
  approve_plan_before_expand?: boolean;
  allowed_agents?: string[];
  // Legacy / forbidden field kept optional only for stripping
  allowed_runtimes?: string[];
}

export interface StudioEdgeData {
  id: string;
  source: string;
  source_output?: string;
  target: string;
  label?: string;
}

export interface StudioSubWorkflowData {
  orchestration_mode?: OrchestrationMode;
  orchestrator?: StudioOrchestratorSpec;
  nodes: StudioNodeData[];
  edges?: StudioEdgeData[];
}

export interface StudioNodeData {
  id: string;
  order: number;
  name: string;
  kind?: NodeKind;
  orchestration_mode?: OrchestrationMode;
  gate?: NodeGate;
  dynamic?: boolean;
  depends_on?: string[];
  outputs?: OutputPortSpec[];
  workflow?: StudioSubWorkflowData;
  when?: string;
  agent?: string;
  worktree?: WorktreeMode;
  capabilities?: StudioCapabilityProfile;
  role_contract?: StudioRoleContract;
  consumes?: StudioConsumeSpec[];
  verify?: StudioVerifierSpec[];
  artifacts?: StudioArtifact[];
  review_gate?: StudioReviewGate;
  /** 兼容 v5.0 DSL 中的 human_review 别名，规范化时自动合并至 review_gate */
  human_review?: StudioReviewGate;
  on_failure?: StudioFailurePolicy;
  plan_source?: string;
  constraints?: StudioDynamicConstraints;
  join_policy?: JoinPolicy;
  // 节点级执行覆写与自定义 Hook（仅 cli 属于历史废弃字段，编辑/发布时自动剥离）
  runtime?: string;
  model?: string;
  reasoning_effort?: string;
  skills?: string[];
  hooks?: string[];
  custom_hooks?: AgentHookConfig[];
  mcp?: string[];
  cli?: string[];
  env?: Record<string, string>;
  prompt_brief?: string;
  /** 插件扩展工作流节点类型标识（如 `plugin:pr-summary-gate`），序列化时无损保留 */
  plugin_node_type?: string;
  /** 插件扩展工作流节点的自定义输入配置载荷，序列化时无损保留 */
  plugin_node_input?: unknown;
}

export interface StudioWorkflowDoc {
  schema: string;
  id: string;
  name: string;
  version: string;
  description?: string;
  orchestration_mode?: OrchestrationMode;
  inputs?: Record<string, StudioInputSpec>;
  orchestrator: StudioOrchestratorSpec;
  /** 工作流共享层配置（默认注入至全部执行节点） */
  shared?: StudioSharedConfig;
  security_floor?: StudioSecurityFloor;
  /** 工作流级声明式会话提醒（由 SessionStart Hook 按时机/角色/节点过滤注入） */
  session_reminders?: StudioSessionReminder[];
  nodes: StudioNodeData[];
  edges?: StudioEdgeData[];
}

export const SLUG_REGEX = /^[a-z][a-z0-9_-]{0,63}$/;
export const NAMESPACED_ID_REGEX = /^[a-z][a-z0-9_-]{0,63}:[a-z][a-z0-9_-]{0,63}$/;
export const DEFAULT_ORCHESTRATOR_AGENT = "orchestrator";
export const DEFAULT_WORKER_AGENT = "worker";

export function isValidSlug(value: string): boolean {
  return SLUG_REGEX.test(value.trim());
}

/** 拆分 `<plugin_id>:<local_id>` 命名空间标识。 */
export function splitNamespacedId(raw?: string | null): {
  namespace: string | null;
  localId: string;
} {
  const clean = (raw ?? "").trim();
  const idx = clean.indexOf(":");
  if (idx > 0 && idx === clean.lastIndexOf(":") && idx < clean.length - 1) {
    return {
      namespace: clean.slice(0, idx),
      localId: clean.slice(idx + 1),
    };
  }
  return { namespace: null, localId: clean };
}

export function isNamespacedId(raw?: string | null): boolean {
  return splitNamespacedId(raw).namespace !== null;
}

export function isValidNamespacedId(value: string): boolean {
  const trimmed = value.trim();
  return SLUG_REGEX.test(trimmed) || NAMESPACED_ID_REGEX.test(trimmed);
}

/** 判断 Agent 是否为只读（核心内置或资产插件提供均严格只读，需派生副本自定义）。 */
export function isReadonlyAgent(agent?: AgentProfile | null): boolean {
  if (!agent) return false;
  return Boolean(
    agent.readonly ||
      agent.source === "builtin" ||
      agent.source === "plugin" ||
      agent.plugin_id
  );
}

/** 兼容旧调用名：当前核心内置与插件智能体统一为只读。 */
export function isReadonlyPluginAgent(agent?: AgentProfile | null): boolean {
  return isReadonlyAgent(agent);
}

export function isValidSafeRelPath(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed) return false;
  if (trimmed.startsWith("/") || trimmed.startsWith("\\") || trimmed.includes(":")) {
    return false;
  }
  const parts = trimmed.split(/[\\/]+/);
  return !parts.some((p) => p === "..");
}

/** 校验工作流声明的禁止写入路径（与后端 validate_forbidden_write_path 对齐：安全相对路径，禁止空值、绝对路径、盘符、空路径段、. 与 ..）。 */
export function isValidForbiddenWritePath(raw: string): boolean {
  const trimmed = (raw ?? "").trim();
  if (!isValidSafeRelPath(trimmed)) return false;
  const normalized = trimmed.replace(/\\/g, "/");
  // 拒绝连续斜杠造成的空路径段
  if (normalized.includes("//")) return false;
  const withoutTrailing = normalized.endsWith("/") ? normalized.slice(0, -1) : normalized;
  if (!withoutTrailing) return false;
  const segments = withoutTrailing.split("/");
  if (segments.some((seg) => !seg || seg === "..")) return false;
  // 至少包含一个非 "." 的有效普通路径段（防止 "." 或 "./" 误锁整个工作区）
  return segments.some((seg) => seg !== ".");
}

export function isBuiltinWorkflowEntry(entry: MarketEntry): boolean {
  return (
    entry.tags.includes("builtin") ||
    entry.tags.includes("official") ||
    entry.archive_rel_path.startsWith("builtins/") ||
    entry.id.includes(":") ||
    entry.source_kind === "official" ||
    entry.source_kind === "official_plugin" ||
    entry.source_kind === "imported_plugin"
  );
}

export function isBuiltinWorkflowId(
  id: string | undefined | null,
  marketEntries: MarketEntry[]
): boolean {
  const clean = (id ?? "").trim();
  if (!clean) return false;
  if (clean.includes(":")) {
    return true;
  }
  return marketEntries.some(
    (m) =>
      (m.id === clean || (m.workflow_ids ?? []).includes(clean)) &&
      isBuiltinWorkflowEntry(m)
  );
}

/** 判断工作流是否属于任何资产插件（官方预置或外部导入），只读不可直接编辑。 */
export function isReadonlyPluginWorkflowId(
  id: string | undefined | null,
  marketEntries: MarketEntry[],
  pluginIds?: Set<string>
): boolean {
  const clean = (id ?? "").trim();
  if (!clean) return false;
  if (clean.includes(":")) return true;
  if (pluginIds?.has(clean)) return true;
  if (isBuiltinWorkflowId(clean, marketEntries)) return true;
  return marketEntries.some(
    (m) =>
      m.source_kind === "imported_plugin" &&
      (m.id === clean || (m.workflow_ids ?? []).includes(clean))
  );
}

export function suggestForkWorkflowIdentity(
  doc: { id?: string; name?: string } | null | undefined,
  marketEntries: MarketEntry[]
): { id: string; name: string; version: string } {
  const existingIds = new Set(marketEntries.map((m) => m.id));
  const { localId } = splitNamespacedId(doc?.id);
  const rawBase = (localId || "custom-workflow")
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  const normalizedBase =
    rawBase && /^[a-z]/.test(rawBase) ? rawBase.replace(/-custom(-\d+)?$/, "") : "custom-workflow";

  let candidateId = `${normalizedBase}-custom`;
  let suffix = 1;
  while (existingIds.has(candidateId) || isBuiltinWorkflowId(candidateId, marketEntries)) {
    suffix += 1;
    candidateId = `${normalizedBase}-custom-${suffix}`;
  }

  const baseName = (doc?.name ?? "").trim().replace(/\s*\(自定义(?:\s*\d+)?\)$/, "");
  const candidateName = baseName
    ? suffix === 1
      ? `${baseName} (自定义)`
      : `${baseName} (自定义 ${suffix})`
    : suffix === 1
    ? "自定义工作流"
    : `自定义工作流 ${suffix}`;

  return {
    id: candidateId,
    name: candidateName,
    version: "1.0.0",
  };
}

/**
 * Mirrors Rust `zf_contracts::agent::normalize_agent_id`:
 * normalizes `builtins/agents/developer.md`, `zf.core/orchestrator`, `zf.builtin/developer`, `developer` -> `developer`.
 */
export function normalizeAgentId(raw?: string | null): string {
  if (!raw) return "";
  const trimmed = raw.trim().replace(/\\/g, "/");
  if (!trimmed) return "";
  // 保留插件命名空间 `<plugin_id>:<local_id>`
  if (trimmed.includes(":") && !trimmed.includes("/")) {
    return trimmed.endsWith(".md") ? trimmed.slice(0, -3) : trimmed;
  }
  let noPrefix = trimmed;
  if (noPrefix.startsWith("zf.core/")) {
    noPrefix = noPrefix.slice("zf.core/".length);
  } else if (noPrefix.startsWith("zf.builtin/")) {
    noPrefix = noPrefix.slice("zf.builtin/".length);
  }
  const lastSeg = noPrefix.split("/").pop() ?? noPrefix;
  return lastSeg.endsWith(".md") ? lastSeg.slice(0, -3) : lastSeg;
}

export function resolveAgentProfile(
  agents: AgentProfile[],
  rawAgent?: string | null
): AgentProfile | null {
  const trimmed = rawAgent?.trim();
  if (!trimmed) return null;
  const exact = agents.find((a) => a.id === trimmed);
  if (exact) return exact;
  const norm = normalizeAgentId(trimmed);
  if (!norm) return null;
  return (
    agents.find((a) => a.id === norm) ??
    agents.find((a) => normalizeAgentId(a.id) === norm) ??
    null
  );
}

export function inferNodeKind(node: StudioNodeData): NodeKind {
  if (node.kind) return node.kind;
  if (node.id === "start") return "start";
  if (node.id === "end") return "end";
  if (node.workflow) return "workflow";
  return "task";
}

/** 归一化输出端口类型（仅保留 next / error；历史 branch / end 兼容归并为 next）。 */
export function normalizeOutputKind(kind?: string | null): OutputKind {
  return kind === "error" ? "error" : "next";
}

export function defaultOutputsForKind(kind: NodeKind): OutputPortSpec[] {
  if (kind === "end") return [];
  if (kind === "start") {
    return [{ id: "next", kind: "next", label: "开始" }];
  }
  return [{ id: "next", kind: "next", label: "下一步" }];
}

export function posKey(scopePath: string[], nodeId: string): string {
  return scopePath.length > 0 ? `${scopePath.join("/")}/${nodeId}` : nodeId;
}

export function serializeLayoutSignature(
  positions: Record<string, { x: number; y: number }>,
  direction: LayoutDirection = "TB"
): string {
  const keys = Object.keys(positions).sort();
  const nodesSig = keys
    .map((k) => `${k}:${Math.round(positions[k].x)},${Math.round(positions[k].y)}`)
    .join("|");
  return `dir=${direction}::${nodesSig}`;
}

/** 解析 `.zf.layout.json`（向后兼容仅包含 nodes 的旧文件）。 */
export function parseLayoutJson(raw: string | null | undefined): {
  positions: Record<string, Point>;
  direction: LayoutDirection;
  edgeRoutes: Record<string, EdgeRoute>;
} {
  if (!raw?.trim()) {
    return { positions: {}, direction: "TB", edgeRoutes: {} };
  }
  try {
    const parsed = JSON.parse(raw) as Partial<LayoutJsonV1> | null;
    if (!parsed || typeof parsed !== "object") {
      return { positions: {}, direction: "TB", edgeRoutes: {} };
    }
    const direction: LayoutDirection = parsed.direction === "LR" ? "LR" : "TB";
    const positions: Record<string, Point> = {};
    if (parsed.nodes && typeof parsed.nodes === "object") {
      for (const [k, v] of Object.entries(parsed.nodes)) {
        if (v && Number.isFinite(v.x) && Number.isFinite(v.y)) {
          positions[k] = { x: v.x, y: v.y };
        }
      }
    }
    const edgeRoutes: Record<string, EdgeRoute> = {};
    if (parsed.edgeRoutes && typeof parsed.edgeRoutes === "object") {
      for (const [eid, r] of Object.entries(parsed.edgeRoutes)) {
        if (!r || !Array.isArray(r.points) || r.points.length < 2) continue;
        const pts = r.points.filter(
          (p): p is Point => Boolean(p) && Number.isFinite(p.x) && Number.isFinite(p.y)
        );
        if (pts.length < 2) continue;
        const labelPos =
          r.labelPos && Number.isFinite(r.labelPos.x) && Number.isFinite(r.labelPos.y)
            ? { x: r.labelPos.x, y: r.labelPos.y }
            : undefined;
        edgeRoutes[eid] = labelPos ? { points: pts, labelPos } : { points: pts };
      }
    }
    return { positions, direction, edgeRoutes };
  } catch {
    return { positions: {}, direction: "TB", edgeRoutes: {} };
  }
}

/** 序列化 `.zf.layout.json`（所有坐标统一四舍五入取整）。 */
export function serializeLayoutJson(
  positions: Record<string, Point>,
  direction: LayoutDirection,
  edgeRoutes: Record<string, EdgeRoute> = {}
): string {
  const nodes: LayoutJsonV1["nodes"] = {};
  for (const [k, pos] of Object.entries(positions)) {
    nodes[k] = { x: Math.round(pos.x), y: Math.round(pos.y), collapsed: false };
  }
  const routes: Record<string, EdgeRoute> = {};
  for (const [eid, r] of Object.entries(edgeRoutes)) {
    if (!r.points || r.points.length < 2) continue;
    const pts = r.points.map((p) => ({ x: Math.round(p.x), y: Math.round(p.y) }));
    routes[eid] = r.labelPos
      ? {
          points: pts,
          labelPos: { x: Math.round(r.labelPos.x), y: Math.round(r.labelPos.y) },
        }
      : { points: pts };
  }
  const payload: LayoutJsonV1 = {
    schema: "zeroflow-layout/v1",
    direction,
    nodes,
    ...(Object.keys(routes).length > 0 ? { edgeRoutes: routes } : {}),
  };
  return JSON.stringify(payload, null, 2);
}

function isNonEmptyObject(obj: unknown): obj is Record<string, unknown> {
  return Boolean(obj && typeof obj === "object" && !Array.isArray(obj) && Object.keys(obj).length > 0);
}

export interface StudioDiagnostic {
  id: string;
  severity: "error" | "warn";
  scopePath: string[];
  nodeId?: string;
  field?: string;
  message: string;
}

function preserveAgentRef(raw?: string | null): string | undefined {
  const trimmed = raw?.trim();
  if (!trimmed) return undefined;
  return trimmed;
}

const VALID_HOOK_EVENTS = new Set([
  "PreToolUse",
  "PostToolUse",
  "SessionStart",
  "PreCompact",
]);

const VALID_REMINDER_TRIGGERS = new Set(["always", "recovery_only"]);

/** 规范化自定义 Hook 列表，完整保留 AgentHookConfig 的全部合法字段。 */
export function sanitizeCustomHooks(items?: AgentHookConfig[]): AgentHookConfig[] {
  if (!Array.isArray(items) || items.length === 0) return [];
  const out: AgentHookConfig[] = [];
  for (const raw of items) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) continue;
    const entry: AgentHookConfig = {
      id: typeof raw.id === "string" ? raw.id.trim() : "",
      // 与后端 AgentHookKind::default() 及 lintCustomHooks 保持一致：仅显式 "command" 为命令型，缺省为 "builtin"
      kind: raw.kind === "command" ? "command" : "builtin",
      event: typeof raw.event === "string" ? raw.event.trim() : "",
      matcher: typeof raw.matcher === "string" ? raw.matcher.trim() : "",
      command: typeof raw.command === "string" ? raw.command.trim() : "",
      enabled: raw.enabled !== false,
    };
    if (typeof raw.timeout_ms === "number" && Number.isFinite(raw.timeout_ms) && raw.timeout_ms > 0) {
      entry.timeout_ms = Math.round(raw.timeout_ms);
    }
    out.push(entry);
  }
  return out;
}

/** 规范化工作流共享层配置：去重列表、保留 custom_hooks 与运行时/环境变量配置，并剥离历史废弃字段 cli。 */
export function sanitizeSharedConfig(shared?: StudioSharedConfig): {
  shared?: StudioSharedConfig;
  strippedCount: number;
} {
  if (!shared || typeof shared !== "object" || Array.isArray(shared)) {
    return { shared: undefined, strippedCount: 0 };
  }
  let strippedCount = 0;
  if ("cli" in shared && shared.cli !== undefined) {
    strippedCount += 1;
  }
  const clean: StudioSharedConfig = {};
  if (typeof shared.runtime === "string" && shared.runtime.trim()) {
    clean.runtime = shared.runtime.trim();
  }
  if (typeof shared.model === "string" && shared.model.trim()) {
    clean.model = shared.model.trim();
  }
  if (typeof shared.reasoning_effort === "string" && shared.reasoning_effort.trim()) {
    clean.reasoning_effort = shared.reasoning_effort.trim();
  }
  if (Array.isArray(shared.skills) && shared.skills.length > 0) {
    const list = Array.from(
      new Set(shared.skills.map((s) => String(s ?? "").trim()).filter(Boolean))
    );
    if (list.length > 0) clean.skills = list;
  }
  if (Array.isArray(shared.mcp) && shared.mcp.length > 0) {
    const list = Array.from(
      new Set(shared.mcp.map((s) => String(s ?? "").trim()).filter(Boolean))
    );
    if (list.length > 0) clean.mcp = list;
  }
  if (Array.isArray(shared.hooks) && shared.hooks.length > 0) {
    const list = Array.from(
      new Set(shared.hooks.map((s) => String(s ?? "").trim()).filter(Boolean))
    );
    if (list.length > 0) clean.hooks = list;
  }
  const customHooks = sanitizeCustomHooks(shared.custom_hooks);
  if (customHooks.length > 0) {
    clean.custom_hooks = customHooks;
  }
  if (isNonEmptyObject(shared.env)) {
    const cleanEnv: Record<string, string> = {};
    for (const [k, v] of Object.entries(shared.env)) {
      const key = k.trim();
      if (!key) continue;
      cleanEnv[key] = typeof v === "string" ? v : String(v ?? "");
    }
    if (Object.keys(cleanEnv).length > 0) {
      clean.env = cleanEnv;
    }
  }
  return {
    shared: Object.keys(clean).length > 0 ? clean : undefined,
    strippedCount,
  };
}

function sanitizeNodeRecursive(node: StudioNodeData): {
  node: StudioNodeData;
  strippedCount: number;
} {
  let stripped = 0;
  // 仅剥离已废弃的 `cli` 字段，完整保留节点级 `prompt_brief` / `runtime` / `model` / `skills` / `mcp` / `hooks` / `custom_hooks` 与 `.zfw` 相对 Agent 路径
  if (node.cli && node.cli.length > 0) stripped += 1;

  const kind = inferNodeKind(node);
  const clean: StudioNodeData = {
    id: node.id,
    order: typeof node.order === "number" && !Number.isNaN(node.order) ? node.order : 0,
    name: node.name,
    kind,
  };

  if (kind !== "start" && kind !== "end") {
    if (node.dynamic) {
      clean.dynamic = true;
    }
    if (node.when && node.when.trim()) {
      clean.when = node.when.trim();
    }
    if (kind === "task") {
      const ag = preserveAgentRef(node.agent);
      if (ag) {
        clean.agent = ag;
      }
    }
    if (node.runtime && node.runtime.trim()) {
      clean.runtime = node.runtime.trim();
    }
    if (node.model && node.model.trim()) {
      clean.model = node.model.trim();
    }
    if (node.reasoning_effort && node.reasoning_effort.trim()) {
      clean.reasoning_effort = node.reasoning_effort.trim();
    }
    if (node.skills && node.skills.length > 0) {
      const list = Array.from(new Set(node.skills.map((s) => s.trim()).filter(Boolean)));
      if (list.length > 0) clean.skills = list;
    }
    if (node.mcp && node.mcp.length > 0) {
      const list = Array.from(new Set(node.mcp.map((s) => s.trim()).filter(Boolean)));
      if (list.length > 0) clean.mcp = list;
    }
    if (node.hooks && node.hooks.length > 0) {
      const list = Array.from(new Set(node.hooks.map((s) => s.trim()).filter(Boolean)));
      if (list.length > 0) clean.hooks = list;
    }
    const customHooks = sanitizeCustomHooks(node.custom_hooks);
    if (customHooks.length > 0) {
      clean.custom_hooks = customHooks;
    }
    if (isNonEmptyObject(node.env)) {
      clean.env = { ...node.env };
    }
    if (node.prompt_brief && node.prompt_brief.trim()) {
      clean.prompt_brief = node.prompt_brief;
    }
    if (typeof node.plugin_node_type === "string" && node.plugin_node_type.trim()) {
      clean.plugin_node_type = node.plugin_node_type.trim();
    }
    if (node.plugin_node_input !== undefined) {
      clean.plugin_node_input =
        typeof structuredClone === "function"
          ? structuredClone(node.plugin_node_input)
          : JSON.parse(JSON.stringify(node.plugin_node_input));
    }
    if (node.worktree && node.worktree !== "inherit") {
      clean.worktree = node.worktree;
    }
    if (node.orchestration_mode) {
      clean.orchestration_mode = node.orchestration_mode;
    }
    if (node.gate && node.gate !== "auto") {
      clean.gate = node.gate;
    }
    if (node.capabilities && typeof node.capabilities === "object" && !Array.isArray(node.capabilities)) {
      const src = node.capabilities;
      const cap: StudioCapabilityProfile = {};
      if (src.shell_mode) cap.shell_mode = src.shell_mode;
      if (src.write_scope) cap.write_scope = src.write_scope;
      if (src.write_paths && src.write_paths.length > 0) {
        const paths = Array.from(
          new Set(src.write_paths.map((p) => p.trim()).filter(Boolean))
        );
        if (paths.length > 0) cap.write_paths = paths;
      }
      if (src.read_budget) {
        const rb: StudioReadBudget = {};
        if (
          typeof src.read_budget.warn_at === "number" &&
          !Number.isNaN(src.read_budget.warn_at)
        ) {
          rb.warn_at = src.read_budget.warn_at;
        }
        if (
          typeof src.read_budget.max_tool_calls === "number" &&
          !Number.isNaN(src.read_budget.max_tool_calls)
        ) {
          rb.max_tool_calls = src.read_budget.max_tool_calls;
        }
        if (Object.keys(rb).length > 0) cap.read_budget = rb;
      }
      if (src.disallow_native_subagent !== undefined) {
        cap.disallow_native_subagent = src.disallow_native_subagent;
      }
      if (src.isolation) cap.isolation = src.isolation;
      if (Object.keys(cap).length > 0) clean.capabilities = cap;
    }
    if (node.role_contract) {
      const rc: StudioRoleContract = {};
      if (node.role_contract.mission && node.role_contract.mission.trim()) {
        rc.mission = node.role_contract.mission.trim();
      }
      if (node.role_contract.forbidden && node.role_contract.forbidden.length > 0) {
        const list = node.role_contract.forbidden.map((s) => s.trim()).filter(Boolean);
        if (list.length > 0) rc.forbidden = list;
      }
      if (Object.keys(rc).length > 0) clean.role_contract = rc;
    }
    if (node.consumes && node.consumes.length > 0) {
      const list = node.consumes
        .filter((c) => c && typeof c.from === "string" && c.from.trim())
        .map((c) => {
          const item: StudioConsumeSpec = { from: c.from.trim() };
          if (c.inject) item.inject = c.inject;
          if (c.section && c.section.trim()) item.section = c.section.trim();
          if (c.optional) item.optional = true;
          return item;
        });
      if (list.length > 0) clean.consumes = list;
    }
    if (node.verify && node.verify.length > 0) {
      clean.verify = node.verify.map((v) => ({ ...v }));
    }
    if (node.join_policy && node.join_policy !== "all_success") {
      clean.join_policy = node.join_policy;
    }
  }

  if (node.depends_on && node.depends_on.length > 0) {
    clean.depends_on = [...node.depends_on];
  }

  if (kind !== "end") {
    const outs =
      node.outputs && node.outputs.length > 0 ? node.outputs : defaultOutputsForKind(kind);
    clean.outputs = outs.map((p) => ({
      id: p.id,
      kind: normalizeOutputKind(p.kind),
      label: p.label,
    }));
  }

  if (kind !== "start" && kind !== "end") {
    if (node.artifacts && node.artifacts.length > 0) {
      clean.artifacts = node.artifacts.map((art) => {
        const entry: StudioArtifact = {
          name: art.name,
          type: art.type || "markdown",
          path: art.path,
        };
        if (art.description && art.description.trim()) {
          entry.description = art.description.trim();
        }
        if (
          (entry.type === "markdown" || entry.type === "data") &&
          art.template &&
          art.template.trim()
        ) {
          entry.template = art.template.trim();
        }
        if (art.required === false) {
          entry.required = false;
        }
        if (art.review_required === true) {
          entry.review_required = true;
        }
        return entry;
      });
    }

    const rawGate = node.review_gate ?? node.human_review;
    if (rawGate) {
      const rg: StudioReviewGate = {
        artifacts: Array.from(
          new Set(
            (rawGate.artifacts ?? [])
              .map((a) => a.trim())
              .filter(Boolean)
          )
        ),
        required: rawGate.required ?? true,
      };
      if (rawGate.title && rawGate.title.trim()) {
        rg.title = rawGate.title.trim();
      }
      if (rawGate.checklist && rawGate.checklist.length > 0) {
        const checklist = rawGate.checklist.map((s) => s.trim()).filter(Boolean);
        if (checklist.length > 0) {
          rg.checklist = checklist;
        }
      }
      clean.review_gate = rg;
    }

    if (node.on_failure) {
      const fp: StudioFailurePolicy = {};
      if (node.on_failure.rework_to && node.on_failure.rework_to.trim()) {
        fp.rework_to = node.on_failure.rework_to.trim();
      }
      if (
        typeof node.on_failure.max_reworks === "number" &&
        !Number.isNaN(node.on_failure.max_reworks)
      ) {
        fp.max_reworks = node.on_failure.max_reworks;
      }
      if (
        typeof node.on_failure.escalation_after === "number" &&
        !Number.isNaN(node.on_failure.escalation_after)
      ) {
        fp.escalation_after = node.on_failure.escalation_after;
      }
      if (node.on_failure.escalation_model && node.on_failure.escalation_model.trim()) {
        fp.escalation_model = node.on_failure.escalation_model.trim();
      }
      if (node.on_failure.strategy && node.on_failure.strategy.trim()) {
        fp.strategy = node.on_failure.strategy.trim();
      }
      if (Object.keys(fp).length > 0) {
        clean.on_failure = fp;
      }
    }

    if (node.dynamic) {
      if (node.plan_source && node.plan_source.trim()) {
        clean.plan_source = node.plan_source.trim();
      }
      if (node.constraints) {
        if (
          node.constraints.allowed_runtimes &&
          node.constraints.allowed_runtimes.length > 0
        ) {
          stripped += 1;
        }
        const c: StudioDynamicConstraints = {};
        if (
          typeof node.constraints.max_nodes === "number" &&
          !Number.isNaN(node.constraints.max_nodes)
        ) {
          c.max_nodes = node.constraints.max_nodes;
        }
        if (
          typeof node.constraints.max_concurrency === "number" &&
          !Number.isNaN(node.constraints.max_concurrency)
        ) {
          c.max_concurrency = node.constraints.max_concurrency;
        }
        if (node.constraints.require_acyclic !== undefined) {
          c.require_acyclic = node.constraints.require_acyclic;
        }
        if (node.constraints.approve_plan_before_expand !== undefined) {
          c.approve_plan_before_expand = node.constraints.approve_plan_before_expand;
        }
        if (node.constraints.allowed_agents && node.constraints.allowed_agents.length > 0) {
          c.allowed_agents = Array.from(
            new Set(
              node.constraints.allowed_agents
                .map((a) => normalizeAgentId(a))
                .filter(Boolean)
            )
          );
        }
        if (Object.keys(c).length > 0) {
          clean.constraints = c;
        }
      }
    }

    if (kind === "workflow") {
      const sub = node.workflow ?? { nodes: [], edges: [] };
      const subNodes: StudioNodeData[] = [];
      for (const sn of sub.nodes ?? []) {
        const res = sanitizeNodeRecursive(sn);
        subNodes.push(res.node);
        stripped += res.strippedCount;
      }
      const subOrchAgent =
        preserveAgentRef(sub.orchestrator?.agent) || DEFAULT_ORCHESTRATOR_AGENT;
      const cleanSubOrch: StudioOrchestratorSpec = { agent: subOrchAgent };
      if (sub.orchestrator?.runtime?.trim()) cleanSubOrch.runtime = sub.orchestrator.runtime.trim();
      if (sub.orchestrator?.model?.trim()) cleanSubOrch.model = sub.orchestrator.model.trim();
      if (sub.orchestrator?.reasoning_effort?.trim()) {
        cleanSubOrch.reasoning_effort = sub.orchestrator.reasoning_effort.trim();
      }
      if (sub.orchestrator?.extra_prompt?.trim()) {
        cleanSubOrch.extra_prompt = sub.orchestrator.extra_prompt;
      }
      const cleanSub: StudioSubWorkflowData = {
        orchestrator: cleanSubOrch,
        nodes: subNodes,
      };
      if (sub.orchestration_mode) {
        cleanSub.orchestration_mode = sub.orchestration_mode;
      }
      if (sub.edges && sub.edges.length > 0) {
        cleanSub.edges = sub.edges.map((e) => sanitizeEdge(e));
      }
      clean.workflow = cleanSub;
    }
  }

  return { node: clean, strippedCount: stripped };
}

function sanitizeEdge(edge: StudioEdgeData): StudioEdgeData {
  const clean: StudioEdgeData = {
    id: edge.id,
    source: edge.source,
    source_output: edge.source_output || "next",
    target: edge.target,
  };
  if (edge.label && edge.label.trim()) {
    clean.label = edge.label.trim();
  }
  return clean;
}

/**
 * v4.0 温和清理：仅去除空字段与已废弃的 `cli` 字段，完整保留节点级覆写、动态简报 `prompt_brief` 与 `.zfw` 相对资产路径。
 */
export function sanitizeWorkflowDoc(doc: StudioWorkflowDoc): {
  doc: StudioWorkflowDoc;
  strippedCount: number;
} {
  let stripped = 0;

  const cleanNodes: StudioNodeData[] = [];
  for (const n of doc.nodes ?? []) {
    const res = sanitizeNodeRecursive(n);
    cleanNodes.push(res.node);
    stripped += res.strippedCount;
  }

  const cleanOrch: StudioOrchestratorSpec = {
    agent: preserveAgentRef(doc.orchestrator?.agent) || DEFAULT_ORCHESTRATOR_AGENT,
  };
  if (doc.orchestrator?.allow_live_patch !== undefined) {
    cleanOrch.allow_live_patch = doc.orchestrator.allow_live_patch;
  }
  if (doc.orchestrator?.runtime?.trim()) cleanOrch.runtime = doc.orchestrator.runtime.trim();
  if (doc.orchestrator?.model?.trim()) cleanOrch.model = doc.orchestrator.model.trim();
  if (doc.orchestrator?.reasoning_effort?.trim()) {
    cleanOrch.reasoning_effort = doc.orchestrator.reasoning_effort.trim();
  }
  if (doc.orchestrator?.extra_prompt?.trim()) {
    cleanOrch.extra_prompt = doc.orchestrator.extra_prompt;
  }

  const clean: StudioWorkflowDoc = {
    schema: doc.schema || "zeroflow/v1",
    id: doc.id ?? "",
    name: doc.name ?? "",
    version: doc.version ?? "1.0.0",
    orchestrator: cleanOrch,
    nodes: cleanNodes,
  };
  if (doc.orchestration_mode) {
    clean.orchestration_mode = doc.orchestration_mode;
  }
  const sharedRes = sanitizeSharedConfig(doc.shared);
  stripped += sharedRes.strippedCount;
  if (sharedRes.shared) {
    clean.shared = sharedRes.shared;
  }

  if (doc.description && doc.description.trim()) {
    clean.description = doc.description;
  }

  if (doc.inputs && Object.keys(doc.inputs).length > 0) {
    const cleanInputs: Record<string, StudioInputSpec> = {};
    for (const [k, spec] of Object.entries(doc.inputs)) {
      if (!spec) continue;
      const entry: StudioInputSpec = {
        type: spec.type || "string",
      };
      if (spec.required) entry.required = true;
      if (spec.label && spec.label.trim()) entry.label = spec.label.trim();
      if (spec.default !== undefined && spec.default !== "") {
        entry.default = spec.default;
      }
      cleanInputs[k] = entry;
    }
    if (Object.keys(cleanInputs).length > 0) {
      clean.inputs = cleanInputs;
    }
  }

  if (doc.security_floor && typeof doc.security_floor === "object" && !Array.isArray(doc.security_floor)) {
    const forbiddenWritePaths = Array.isArray(doc.security_floor.forbidden_write_paths)
      ? Array.from(
          new Set(
            doc.security_floor.forbidden_write_paths
              .map((p) => String(p ?? "").trim())
              .filter(Boolean)
          )
        )
      : [];
    const protectSecrets = doc.security_floor.protect_secrets ?? true;
    const sf: StudioSecurityFloor = {
      readonly_zeroflow: true,
      disallow_native_subagent: doc.security_floor.disallow_native_subagent ?? true,
      disallow_native_ask: true,
      allow_orchestrator_patch: Boolean(doc.security_floor.allow_orchestrator_patch),
      require_approval_for_patch: doc.security_floor.require_approval_for_patch ?? true,
      protect_secrets: protectSecrets,
    };
    if (forbiddenWritePaths.length > 0) {
      sf.forbidden_write_paths = forbiddenWritePaths;
    }
    const isDefault =
      sf.disallow_native_subagent === true &&
      !sf.allow_orchestrator_patch &&
      sf.require_approval_for_patch === true &&
      sf.protect_secrets === true &&
      forbiddenWritePaths.length === 0;
    if (!isDefault) {
      clean.security_floor = sf;
    }
  }

  if (Array.isArray(doc.session_reminders) && doc.session_reminders.length > 0) {
    const cleanReminders: StudioSessionReminder[] = [];
    for (const rawRem of doc.session_reminders) {
      if (!rawRem || typeof rawRem !== "object" || Array.isArray(rawRem)) continue;
      const content = typeof rawRem.content === "string" ? rawRem.content.trim() : "";
      if (!content) continue;
      const entry: StudioSessionReminder = {
        content,
        when: rawRem.when === "recovery_only" ? "recovery_only" : "always",
      };
      if (typeof rawRem.title === "string" && rawRem.title.trim()) {
        entry.title = rawRem.title.trim();
      }
      if (Array.isArray(rawRem.roles) && rawRem.roles.length > 0) {
        const roles = Array.from(
          new Set(rawRem.roles.map((r) => String(r ?? "").trim().toLowerCase()).filter(Boolean))
        );
        if (roles.length > 0) entry.roles = roles;
      }
      if (Array.isArray(rawRem.nodes) && rawRem.nodes.length > 0) {
        const nodes = Array.from(
          new Set(rawRem.nodes.map((n) => String(n ?? "").trim()).filter(Boolean))
        );
        if (nodes.length > 0) entry.nodes = nodes;
      }
      cleanReminders.push(entry);
    }
    if (cleanReminders.length > 0) {
      clean.session_reminders = cleanReminders;
    }
  }

  if (doc.edges && doc.edges.length > 0) {
    clean.edges = doc.edges.map((e) => sanitizeEdge(e));
  }

  return { doc: clean, strippedCount: stripped };
}

export function dumpWorkflowYaml(doc: StudioWorkflowDoc): string {
  return yaml.dump(doc, { lineWidth: 100, noRefs: true });
}

export function sanitizeWorkflowYaml(raw: string): {
  yaml: string;
  doc: StudioWorkflowDoc;
  strippedCount: number;
} | null {
  try {
    const parsed = yaml.load(raw) as StudioWorkflowDoc | null;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
      return null;
    }
    const { doc, strippedCount } = sanitizeWorkflowDoc(parsed);
    return { yaml: dumpWorkflowYaml(doc), doc, strippedCount };
  } catch {
    return null;
  }
}

export function lintWorkflowDoc(
  doc: StudioWorkflowDoc | null,
  agents: AgentProfile[]
): StudioDiagnostic[] {
  const diags: StudioDiagnostic[] = [];
  if (!doc) {
    diags.push({
      id: "yaml-invalid",
      severity: "error",
      scopePath: [],
      message: "YAML 语法无效或缺少顶层 nodes 数组",
    });
    return diags;
  }

  if (!isValidNamespacedId(doc.id ?? "")) {
    diags.push({
      id: "wf-id",
      severity: "error",
      scopePath: [],
      field: "id",
      message: `工作流 ID "${doc.id || "(空)"}" 需以小写字母开头，仅含小写字母/数字/-/_（插件只读工作流可含命名空间前缀 :）`,
    });
  }

  // 校验安全底线禁止写入路径（与后端 validate_forbidden_write_path 对齐，容忍实时 YAML 编辑非数组中间态）
  const rawForbiddenPaths: unknown =
    doc.security_floor && typeof doc.security_floor === "object" && !Array.isArray(doc.security_floor)
      ? doc.security_floor.forbidden_write_paths
      : undefined;
  if (rawForbiddenPaths !== undefined && rawForbiddenPaths !== null) {
    if (!Array.isArray(rawForbiddenPaths)) {
      diags.push({
        id: "wf-forbidden-path:type",
        severity: "error",
        scopePath: [],
        field: "security_floor.forbidden_write_paths",
        message: "安全底线 forbidden_write_paths 须为列表",
      });
    } else {
      for (const [idx, rawPath] of rawForbiddenPaths.entries()) {
        const pathStr = typeof rawPath === "string" ? rawPath : String(rawPath ?? "");
        if (!isValidForbiddenWritePath(pathStr)) {
          diags.push({
            id: `wf-forbidden-path:${idx}`,
            severity: "error",
            scopePath: [],
            field: "security_floor.forbidden_write_paths",
            message: `禁止写入路径 "${pathStr || "(空)"}" 不合法（须为安全相对路径，禁止空值、绝对路径、盘符、空路径段、. 或 ..）`,
          });
        }
      }
    }
  }

  // 校验工作流级声明式会话提醒（与后端 validate_session_reminders 对齐，容忍实时 YAML 编辑中间态）
  const rawReminders: unknown = doc.session_reminders;
  if (rawReminders !== undefined && rawReminders !== null) {
    if (!Array.isArray(rawReminders)) {
      diags.push({
        id: "wf-reminder:type",
        severity: "error",
        scopePath: [],
        field: "session_reminders",
        message: "工作流会话提醒 session_reminders 须为列表",
      });
    } else {
      for (const [idx, rem] of rawReminders.entries()) {
        if (!rem || typeof rem !== "object" || Array.isArray(rem)) {
          diags.push({
            id: `wf-reminder:${idx}:content`,
            severity: "error",
            scopePath: [],
            field: "session_reminders",
            message: `第 ${idx + 1} 条会话提醒须为对象配置且正文 content 不能为空`,
          });
          continue;
        }
        const remObj = rem as Record<string, unknown>;
        if (!String(remObj.content ?? "").trim()) {
          diags.push({
            id: `wf-reminder:${idx}:content`,
            severity: "error",
            scopePath: [],
            field: "session_reminders",
            message: `第 ${idx + 1} 条会话提醒的正文 content 不能为空`,
          });
        }
        const rawWhen = remObj.when;
        if (rawWhen !== undefined && rawWhen !== null && rawWhen !== "") {
          const whenStr = typeof rawWhen === "string" ? rawWhen.trim() : String(rawWhen);
          if (typeof rawWhen !== "string" || !VALID_REMINDER_TRIGGERS.has(whenStr)) {
            diags.push({
              id: `wf-reminder:${idx}:when`,
              severity: "error",
              scopePath: [],
              field: "session_reminders",
              message: `第 ${idx + 1} 条会话提醒的 when 仅允许 always 或 recovery_only，实际为 "${whenStr}"`,
            });
          }
        }
        const rawRoles = remObj.roles;
        if (rawRoles !== undefined && rawRoles !== null) {
          if (!Array.isArray(rawRoles)) {
            diags.push({
              id: `wf-reminder:${idx}:roles-type`,
              severity: "error",
              scopePath: [],
              field: "session_reminders",
              message: `第 ${idx + 1} 条会话提醒的 roles 须为列表`,
            });
          } else {
            for (const [rIdx, role] of rawRoles.entries()) {
              const norm = String(role ?? "").trim().toLowerCase();
              if (norm !== "executor" && norm !== "orchestrator") {
                diags.push({
                  id: `wf-reminder:${idx}:role:${rIdx}`,
                  severity: "error",
                  scopePath: [],
                  field: "session_reminders",
                  message: `第 ${idx + 1} 条会话提醒的 roles 仅允许 executor 或 orchestrator，实际为 "${role ?? ""}"`,
                });
              }
            }
          }
        }
        const rawNodes = remObj.nodes;
        if (rawNodes !== undefined && rawNodes !== null) {
          if (!Array.isArray(rawNodes)) {
            diags.push({
              id: `wf-reminder:${idx}:nodes-type`,
              severity: "error",
              scopePath: [],
              field: "session_reminders",
              message: `第 ${idx + 1} 条会话提醒的 nodes 须为列表`,
            });
          } else {
            for (const [nIdx, nodeRef] of rawNodes.entries()) {
              if (!String(nodeRef ?? "").trim()) {
                diags.push({
                  id: `wf-reminder:${idx}:node:${nIdx}`,
                  severity: "error",
                  scopePath: [],
                  field: "session_reminders",
                  message: `第 ${idx + 1} 条会话提醒的 nodes 中不可包含空节点 ID`,
                });
              }
            }
          }
        }
      }
    }
  }

  // 校验共享层与节点级自定义命令 Hook（与后端 validate_custom_hooks 对齐，容忍实时 YAML 编辑中间态）
  const lintCustomHooks = (
    hooks: unknown,
    scopePath: string[],
    nodeId?: string,
    nodeName?: string
  ) => {
    if (hooks === undefined || hooks === null) return;
    const prefix = nodeId ? `${scopePath.join("/")}/${nodeId}:custom-hook` : "wf-shared-hook";
    const label = nodeId ? `节点「${nodeName || nodeId}」的` : "工作流共享层";
    const field = nodeId ? "custom_hooks" : "shared.custom_hooks";
    if (!Array.isArray(hooks)) {
      diags.push({
        id: `${prefix}:type`,
        severity: "error",
        scopePath,
        nodeId,
        field,
        message: `${label}自定义 Hook 配置 custom_hooks 须为列表`,
      });
      return;
    }
    for (const [idx, rawHook] of hooks.entries()) {
      if (!rawHook || typeof rawHook !== "object" || Array.isArray(rawHook)) {
        diags.push({
          id: `${prefix}:${idx}:type`,
          severity: "error",
          scopePath,
          nodeId,
          field,
          message: `${label}第 ${idx + 1} 条自定义 Hook 须为对象配置`,
        });
        continue;
      }
      const h = rawHook as Record<string, unknown>;
      if (h.enabled === false || h.kind !== "command") continue;
      const hid = typeof h.id === "string" ? h.id.trim() : "";
      if (!hid) {
        diags.push({
          id: `${prefix}:${idx}:id`,
          severity: "error",
          scopePath,
          nodeId,
          field,
          message: `${label}第 ${idx + 1} 条自定义 Hook 的 id 不能为空`,
        });
      }
      if (!(typeof h.command === "string" ? h.command.trim() : "")) {
        diags.push({
          id: `${prefix}:${idx}:command`,
          severity: "error",
          scopePath,
          nodeId,
          field,
          message: `${label}自定义 Hook "${hid || `#${idx + 1}`}" 的 command 不能为空`,
        });
      }
      const ev = typeof h.event === "string" ? h.event.trim() : "";
      if (ev && !VALID_HOOK_EVENTS.has(ev)) {
        diags.push({
          id: `${prefix}:${idx}:event`,
          severity: "error",
          scopePath,
          nodeId,
          field,
          message: `${label}自定义 Hook "${hid || `#${idx + 1}`}" 的事件 "${ev}" 非法`,
        });
      }
    }
  };

  const sharedCustomHooks: unknown =
    doc.shared && typeof doc.shared === "object" && !Array.isArray(doc.shared)
      ? doc.shared.custom_hooks
      : undefined;
  lintCustomHooks(sharedCustomHooks, []);

  const allArtRefs = new Set(collectAllArtifactRefs(doc).map((r) => r.ref));

  const walkScope = (
    rawNodes: StudioNodeData[],
    rawEdges: StudioEdgeData[],
    scopePath: string[]
  ) => {
    const seenIds = new Set<string>();
    const nodeById = new Map<string, StudioNodeData>();
    let hasStart = false;
    let hasEnd = false;

    for (const n of rawNodes) {
      const kind = inferNodeKind(n);
      if (kind === "start") hasStart = true;
      if (kind === "end") hasEnd = true;
      if (!isValidSlug(n.id)) {
        diags.push({
          id: `${scopePath.join("/")}/${n.id}:id`,
          severity: "error",
          scopePath,
          nodeId: n.id,
          field: "id",
          message: `节点 "${n.name || n.id}" 的 ID 格式不合法`,
        });
      }
      if (seenIds.has(n.id)) {
        diags.push({
          id: `${scopePath.join("/")}/${n.id}:dup`,
          severity: "error",
          scopePath,
          nodeId: n.id,
          field: "id",
          message: `同级作用域存在重复节点 ID "${n.id}"`,
        });
      }
      seenIds.add(n.id);
      nodeById.set(n.id, n);

      if (kind !== "start" && kind !== "end") {
        const agentRef = kind === "workflow" ? n.workflow?.orchestrator?.agent : n.agent;
        if (
          agentRef &&
          !agentRef.startsWith("agents/") &&
          !agentRef.startsWith("zf.core/") &&
          !resolveAgentProfile(agents, agentRef)
        ) {
          diags.push({
            id: `${scopePath.join("/")}/${n.id}:agent`,
            severity: "warn",
            scopePath,
            nodeId: n.id,
            field: "agent",
            message: `节点「${n.name}」引用的 Agent "${agentRef}" 未在本地定义（运行时将回退默认角色）`,
          });
        }

        for (const art of n.artifacts ?? []) {
          if (!isValidSafeRelPath(art.path)) {
            diags.push({
              id: `${scopePath.join("/")}/${n.id}:art:${art.name}`,
              severity: "error",
              scopePath,
              nodeId: n.id,
              field: "artifacts",
              message: `节点「${n.name}」的交付件 "${art.name}" 路径不合法（禁止绝对路径或 ..）`,
            });
          }
          if (art.type !== "markdown" && art.template?.trim()) {
            diags.push({
              id: `${scopePath.join("/")}/${n.id}:tpl:${art.name}`,
              severity: "error",
              scopePath,
              nodeId: n.id,
              field: "artifacts",
              message: `节点「${n.name}」的非 markdown 产物 "${art.name}" 不可配置模板`,
            });
          }
        }

        if (n.dynamic && n.plan_source?.trim()) {
          const ps = n.plan_source.trim();
          const parts = ps.split(".");
          if (parts.length !== 2 || parts.some((p) => !p.trim())) {
            diags.push({
              id: `${scopePath.join("/")}/${n.id}:plan_source`,
              severity: "error",
              scopePath,
              nodeId: n.id,
              field: "plan_source",
              message: `动态节点「${n.name}」的计划来源 "${ps}" 格式须为 <node_id>.<artifact_name>`,
            });
          } else if (allArtRefs.size > 0 && !allArtRefs.has(ps)) {
            diags.push({
              id: `${scopePath.join("/")}/${n.id}:plan_missing`,
              severity: "warn",
              scopePath,
              nodeId: n.id,
              field: "plan_source",
              message: `动态节点「${n.name}」引用的计划产物 "${ps}" 未在当前工作流中声明`,
            });
          }
        }

        lintCustomHooks(n.custom_hooks, scopePath, n.id, n.name);

        if (kind === "workflow") {
          const subNodes = n.workflow?.nodes ?? [];
          const subEdges = n.workflow?.edges ?? [];
          walkScope(subNodes, subEdges, [...scopePath, n.id]);
        }
      }
    }

    if (!hasStart || !hasEnd) {
      diags.push({
        id: `${scopePath.join("/")}:control`,
        severity: "error",
        scopePath,
        message: `${scopePath.length === 0 ? "主流程" : `子流程 ${scopePath.join("/")}`} 缺少 start 或 end 控制节点`,
      });
    }

    // 孤立节点检查 + 正向边环检测
    const inDeg = new Map<string, number>();
    const outDeg = new Map<string, number>();
    const adj = new Map<string, string[]>();
    for (const id of nodeById.keys()) {
      inDeg.set(id, 0);
      outDeg.set(id, 0);
      adj.set(id, []);
    }

    for (const e of rawEdges) {
      if (!nodeById.has(e.source) || !nodeById.has(e.target)) {
        diags.push({
          id: `${scopePath.join("/")}:edge:${e.id}`,
          severity: "error",
          scopePath,
          message: `连线 "${e.id}" 引用了不存在的节点 (${e.source} -> ${e.target})`,
        });
        continue;
      }
      outDeg.set(e.source, (outDeg.get(e.source) ?? 0) + 1);
      inDeg.set(e.target, (inDeg.get(e.target) ?? 0) + 1);
      const srcNode = nodeById.get(e.source)!;
      const outPort = (srcNode.outputs ?? defaultOutputsForKind(inferNodeKind(srcNode))).find(
        (p) => p.id === (e.source_output || "next")
      );
      const isErrorEdge = outPort?.kind === "error" || e.source_output === "error";
      if (!isErrorEdge) {
        adj.get(e.source)!.push(e.target);
      }
    }

    for (const n of rawNodes) {
      const k = inferNodeKind(n);
      if (k !== "start" && k !== "end") {
        if ((inDeg.get(n.id) ?? 0) === 0) {
          diags.push({
            id: `${scopePath.join("/")}/${n.id}:orphan-in`,
            severity: "warn",
            scopePath,
            nodeId: n.id,
            message: `节点「${n.name}」没有任何前置连线，运行期不会被自动触发`,
          });
        }
        if ((outDeg.get(n.id) ?? 0) === 0) {
          diags.push({
            id: `${scopePath.join("/")}/${n.id}:orphan-out`,
            severity: "warn",
            scopePath,
            nodeId: n.id,
            message: `节点「${n.name}」没有后继连线，完成后无法流转到下一阶段`,
          });
        }
      }
    }

    // Kahn 正向环检测
    const kahnIn = new Map<string, number>();
    for (const id of nodeById.keys()) kahnIn.set(id, 0);
    for (const targets of adj.values()) {
      for (const t of targets) kahnIn.set(t, (kahnIn.get(t) ?? 0) + 1);
    }
    const queue = Array.from(kahnIn.entries())
      .filter(([, d]) => d === 0)
      .map(([id]) => id);
    let visited = 0;
    while (queue.length > 0) {
      const cur = queue.shift()!;
      visited += 1;
      for (const nxt of adj.get(cur) ?? []) {
        const nd = (kahnIn.get(nxt) ?? 1) - 1;
        kahnIn.set(nxt, nd);
        if (nd === 0) queue.push(nxt);
      }
    }
    if (visited < nodeById.size) {
      diags.push({
        id: `${scopePath.join("/")}:cycle`,
        severity: "error",
        scopePath,
        message: `${scopePath.length === 0 ? "主流程" : `子流程 ${scopePath.join("/")}`} 存在正向有向环（返工回路请使用 error 出口）`,
      });
    }
  };

  walkScope(doc.nodes ?? [], doc.edges ?? [], []);
  return diags;
}

export function buildNewWorkflowDoc(opts: {
  id: string;
  name: string;
  version: string;
  description?: string;
  preset: "blank" | "single";
}): StudioWorkflowDoc {
  const doc: StudioWorkflowDoc = {
    schema: "zeroflow/v1",
    id: opts.id,
    name: opts.name,
    version: opts.version || "1.0.0",
    orchestrator: {
      agent: DEFAULT_ORCHESTRATOR_AGENT,
    },
    nodes:
      opts.preset === "single"
        ? [
            {
              id: "start",
              order: 0,
              name: "开始",
              kind: "start",
              outputs: [{ id: "next", kind: "next", label: "开始" }],
            },
            {
              id: "task-1",
              order: 1,
              name: "任务 1",
              kind: "task",
              agent: DEFAULT_WORKER_AGENT,
              outputs: [{ id: "next", kind: "next", label: "下一步" }],
            },
            {
              id: "end",
              order: 99,
              name: "结束",
              kind: "end",
            },
          ]
        : [
            {
              id: "start",
              order: 0,
              name: "开始",
              kind: "start",
              outputs: [{ id: "next", kind: "next", label: "开始" }],
            },
            {
              id: "end",
              order: 99,
              name: "结束",
              kind: "end",
            },
          ],
    edges:
      opts.preset === "single"
        ? [
            { id: "e-1", source: "start", source_output: "next", target: "task-1" },
            { id: "e-2", source: "task-1", source_output: "next", target: "end" },
          ]
        : [{ id: "e-1", source: "start", source_output: "next", target: "end" }],
  };
  if (opts.description && opts.description.trim()) {
    doc.description = opts.description.trim();
  }
  return doc;
}

export function buildNewWorkflowYaml(opts: {
  id: string;
  name: string;
  version: string;
  description?: string;
  preset: "blank" | "single";
}): string {
  return dumpWorkflowYaml(buildNewWorkflowDoc(opts));
}

export function createStarterCanvasYaml(): string {
  return buildNewWorkflowYaml({
    id: "custom-workflow",
    name: "新建工作流",
    version: "1.0.0",
    preset: "single",
  });
}

export function getScopeContainer(
  doc: StudioWorkflowDoc,
  scopePath: string[]
): {
  nodes: StudioNodeData[];
  edges: StudioEdgeData[];
  breadcrumbs: Array<{ id: string; name: string }>;
} | null {
  let nodes = doc.nodes ?? [];
  let edges = doc.edges ?? [];
  const breadcrumbs: Array<{ id: string; name: string }> = [];

  for (const seg of scopePath) {
    const found = nodes.find((n) => n.id === seg && inferNodeKind(n) === "workflow");
    if (!found) return null;
    breadcrumbs.push({ id: found.id, name: found.name });
    if (!found.workflow) {
      found.workflow = {
        orchestrator: { agent: DEFAULT_ORCHESTRATOR_AGENT },
        nodes: [],
        edges: [],
      };
    }
    nodes = found.workflow.nodes ?? [];
    edges = found.workflow.edges ?? [];
  }
  return { nodes, edges, breadcrumbs };
}

export function ensureScopeControlNodes(
  nodes: StudioNodeData[],
  edges: StudioEdgeData[]
): { nodes: StudioNodeData[]; edges: StudioEdgeData[] } {
  const nextNodes = [...nodes];
  const nextEdges = [...edges];
  if (!nextNodes.some((n) => inferNodeKind(n) === "start")) {
    nextNodes.unshift({
      id: "start",
      order: 0,
      name: "开始",
      kind: "start",
      outputs: defaultOutputsForKind("start"),
    });
  }
  if (!nextNodes.some((n) => inferNodeKind(n) === "end")) {
    nextNodes.push({
      id: "end",
      order: 99,
      name: "结束",
      kind: "end",
      outputs: [],
    });
  }
  if (nextEdges.length === 0) {
    for (const n of nextNodes) {
      for (const dep of n.depends_on ?? []) {
        nextEdges.push({
          id: `${dep}->${n.id}`,
          source: dep,
          source_output: "next",
          target: n.id,
        });
      }
    }
  }
  return { nodes: nextNodes, edges: nextEdges };
}

export function deriveIncomingDependencies(
  nodes: StudioNodeData[],
  edges: StudioEdgeData[],
  targetNodeId: string
): string[] {
  const byId = new Map(nodes.map((n) => [n.id, n]));
  const deps: string[] = [];
  for (const edge of edges) {
    if (edge.target !== targetNodeId) continue;
    const src = byId.get(edge.source);
    const outPort = (
      src?.outputs ?? (src ? defaultOutputsForKind(inferNodeKind(src)) : [])
    ).find((p) => p.id === (edge.source_output || "next"));
    const isErr = outPort?.kind === "error" || edge.source_output === "error";
    if (!isErr && !deps.includes(edge.source)) {
      deps.push(edge.source);
    }
  }
  return deps;
}

export function applyScopeGraph(
  doc: StudioWorkflowDoc,
  scopePath: string[],
  mutator: (nodes: StudioNodeData[], edges: StudioEdgeData[]) => {
    nodes: StudioNodeData[];
    edges: StudioEdgeData[];
  }
) {
  if (scopePath.length === 0) {
    const base = ensureScopeControlNodes(doc.nodes ?? [], doc.edges ?? []);
    const res = mutator(base.nodes, base.edges);
    doc.nodes = res.nodes;
    doc.edges = res.edges;
    return;
  }

  let curNodes = doc.nodes ?? [];
  for (let i = 0; i < scopePath.length - 1; i++) {
    const seg = scopePath[i];
    const wfNode = curNodes.find((n) => n.id === seg && inferNodeKind(n) === "workflow");
    if (!wfNode) return;
    if (!wfNode.workflow) {
      wfNode.workflow = {
        orchestrator: { agent: DEFAULT_ORCHESTRATOR_AGENT },
        nodes: [],
        edges: [],
      };
    }
    curNodes = wfNode.workflow.nodes;
  }
  const leafId = scopePath[scopePath.length - 1];
  const leafWf = curNodes.find((n) => n.id === leafId && inferNodeKind(n) === "workflow");
  if (!leafWf) return;
  if (!leafWf.workflow) {
    leafWf.workflow = {
      orchestrator: { agent: DEFAULT_ORCHESTRATOR_AGENT },
      nodes: [],
      edges: [],
    };
  }
  const base = ensureScopeControlNodes(leafWf.workflow.nodes ?? [], leafWf.workflow.edges ?? []);
  const res = mutator(base.nodes, base.edges);
  leafWf.workflow.nodes = res.nodes;
  leafWf.workflow.edges = res.edges;
}

export interface ArtifactRefOption {
  ref: string;
  nodeId: string;
  nodeName: string;
  artifactName: string;
  path: string;
}

export function collectAllArtifactRefs(doc: StudioWorkflowDoc | null): ArtifactRefOption[] {
  if (!doc) return [];
  const out: ArtifactRefOption[] = [];
  const walk = (nodes: StudioNodeData[]) => {
    for (const n of nodes) {
      for (const art of n.artifacts ?? []) {
        if (art.name?.trim()) {
          out.push({
            ref: `${n.id}.${art.name}`,
            nodeId: n.id,
            nodeName: n.name,
            artifactName: art.name,
            path: art.path,
          });
        }
      }
      if (n.workflow?.nodes) {
        walk(n.workflow.nodes);
      }
    }
  };
  walk(doc.nodes ?? []);
  return out;
}

export function rewritePlanSourceRefsRecursive(
  nodes: StudioNodeData[],
  oldNodeId: string,
  newNodeId: string
): void {
  const prefix = `${oldNodeId}.`;
  for (const n of nodes) {
    if (n.plan_source && n.plan_source.startsWith(prefix)) {
      n.plan_source = `${newNodeId}.${n.plan_source.slice(prefix.length)}`;
    }
    if (n.workflow?.nodes) {
      rewritePlanSourceRefsRecursive(n.workflow.nodes, oldNodeId, newNodeId);
    }
  }
}

export function createDefaultSubWorkflow(seedOrder = 1): StudioSubWorkflowData {
  return {
    orchestrator: { agent: DEFAULT_ORCHESTRATOR_AGENT },
    nodes: [
      {
        id: "start",
        order: 0,
        name: "开始",
        kind: "start",
        outputs: defaultOutputsForKind("start"),
      },
      {
        id: "task-1",
        order: 1,
        name: "子任务 1",
        kind: "task",
        agent: DEFAULT_WORKER_AGENT,
        outputs: defaultOutputsForKind("task"),
      },
      {
        id: "end",
        order: 99,
        name: "结束",
        kind: "end",
      },
    ],
    edges: [
      { id: `es-${seedOrder}-1`, source: "start", source_output: "next", target: "task-1" },
      { id: `es-${seedOrder}-2`, source: "task-1", source_output: "next", target: "end" },
    ],
  };
}
