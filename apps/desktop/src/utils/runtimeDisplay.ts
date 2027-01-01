import type { RuntimeView } from "../types";

export interface ResolvedModelDisplayInfo {
  /** 用于界面直接展示的名称（优先友好名，未命中时回退原始 ID） */
  label: string;
  /** 是否命中了扫描缓存中的友好展示名 */
  isFriendly: boolean;
  /** 悬浮提示文案：友好名与原始 ID 不同时保留 `友好名 (原始ID)` 便于排错 */
  tooltip: string;
}

/** 运行时 ID 双向别名映射（用于统一本地日志扫描 ID 与运行配置 ID） */
const RUNTIME_ALIASES: Record<string, readonly string[]> = {
  antigravity: ["agy"],
  agy: ["antigravity"],
};

/** 常见本机 CLI 运行时规范 ID 的友好展示名兜底映射 */
const CANONICAL_RUNTIME_DISPLAY_NAMES: Record<string, string> = {
  "claude-code": "Claude Code",
  codex: "Codex",
  antigravity: "Antigravity",
  agy: "Antigravity",
  gemini: "Gemini CLI",
  copilot: "GitHub Copilot",
  opencode: "OpenCode",
  pi: "Pi",
  codebuddy: "CodeBuddy",
  "grok-build": "Grok Build",
  dsh: "DeepSeek Harness",
  qoder: "Qoder",
};

/** 在运行时配置中按精确 ID 与别名查找匹配项 */
function findMatchingRuntime(
  runtimeConfigs: readonly RuntimeView[] | undefined,
  runtimeId: string
): RuntimeView | undefined {
  const raw = runtimeId.trim();
  if (!raw || !runtimeConfigs || runtimeConfigs.length === 0) {
    return undefined;
  }
  const direct = runtimeConfigs.find((item) => item.runtime_id === raw);
  if (direct) return direct;

  const lower = raw.toLowerCase();
  const aliases = RUNTIME_ALIASES[lower];
  if (aliases && aliases.length > 0) {
    const byAlias = runtimeConfigs.find((item) => {
      const idLower = item.runtime_id.toLowerCase();
      const adapterLower = item.adapter_id?.toLowerCase() ?? "";
      return aliases.includes(idLower) || aliases.includes(adapterLower);
    });
    if (byAlias) return byAlias;
  }

  return runtimeConfigs.find((item) => item.runtime_id.toLowerCase() === lower);
}

/**
 * 从运行时配置列表中解析运行时的友好展示名；
 * 1. 优先匹配已配置的 `runtimeConfigs`（兼容 `antigravity` ↔ `agy` 别名）；
 * 2. 未配置时对常见本机 CLI 规范 ID 回退内置友好展示名；
 * 3. 仍未命中则回退为原始 `runtimeId`。
 */
export function resolveRuntimeDisplayName(
  runtimeConfigs: readonly RuntimeView[] | undefined,
  runtimeId: string
): string {
  const raw = runtimeId.trim();
  if (!raw) {
    return runtimeId;
  }
  const rt = findMatchingRuntime(runtimeConfigs, raw);
  const display = rt?.display_name?.trim() || rt?.scan?.display_name?.trim();
  if (display) return display;

  const canonical = CANONICAL_RUNTIME_DISPLAY_NAMES[raw.toLowerCase()];
  return canonical || runtimeId;
}

/**
 * 从运行时探测缓存（`rt.scan.models`）解析模型的友好展示信息：
 * 1. 优先在 `runtimeId` 对应运行时的扫描模型列表中精确匹配 `m.id === modelId`（兼容别名）；
 * 2. 未命中时跨全部运行时扫描模型兜底精确匹配；
 * 3. 仍未命中则回退原始 `modelId` 并标记 `isFriendly = false`。
 */
export function resolveModelDisplayInfo(
  runtimeConfigs: readonly RuntimeView[] | undefined,
  runtimeId: string | null | undefined,
  modelId: string
): ResolvedModelDisplayInfo {
  const rawModel = modelId.trim();
  if (!rawModel || !runtimeConfigs || runtimeConfigs.length === 0) {
    return { label: modelId, isFriendly: false, tooltip: modelId };
  }

  const targetRt = runtimeId ? findMatchingRuntime(runtimeConfigs, runtimeId) : undefined;
  const matchedInTarget = targetRt?.scan?.models?.find((m) => m.id === rawModel);
  const targetDisplay = matchedInTarget?.display_name?.trim();
  if (targetDisplay) {
    return {
      label: targetDisplay,
      isFriendly: true,
      tooltip:
        targetDisplay !== rawModel ? `${targetDisplay} (${rawModel})` : rawModel,
    };
  }

  for (const rt of runtimeConfigs) {
    if (rt === targetRt) continue;
    const matched = rt.scan?.models?.find((m) => m.id === rawModel);
    const display = matched?.display_name?.trim();
    if (display) {
      return {
        label: display,
        isFriendly: true,
        tooltip: display !== rawModel ? `${display} (${rawModel})` : rawModel,
      };
    }
  }

  return { label: modelId, isFriendly: false, tooltip: modelId };
}

/**
 * 便捷获取模型友好展示名；未命中时回退为原始 `modelId`。
 */
export function resolveModelDisplayName(
  runtimeConfigs: readonly RuntimeView[] | undefined,
  runtimeId: string | null | undefined,
  modelId: string
): string {
  return resolveModelDisplayInfo(runtimeConfigs, runtimeId, modelId).label;
}

/** 思考等级标准英文展示名映射（全站统一英文，不使用中文） */
const REASONING_EFFORT_ENGLISH_MAP: Record<string, string> = {
  minimal: "Minimal",
  none: "None",
  off: "Off",
  low: "Low",
  medium: "Medium",
  med: "Medium",
  high: "High",
  xhigh: "XHigh",
  extra_high: "XHigh",
  "extra-high": "XHigh",
  "x-high": "XHigh",
  max: "Max",
  ultra: "Ultra",
  default: "Default",
};

/**
 * 将思考等级原始值统一格式化为英文标签：
 * - 空值返回 `fallback`（默认空字符串，传入 `"Default"` 时返回 `"Default"`）；
 * - 已知标准档位返回首字母大写的规范英文（如 `Low` / `Medium` / `High` / `XHigh`）；
 * - 其他未知档位保留去首尾空格后的原文。
 */
export function formatReasoningEffortLabel(
  raw?: string | null,
  fallback = ""
): string {
  const clean = (raw ?? "").trim();
  if (!clean) return fallback;
  return REASONING_EFFORT_ENGLISH_MAP[clean.toLowerCase()] ?? clean;
}

/** 支持官方品牌 Logo 渲染的运行时标识 */
export type RuntimeBrandId =
  | "claude"
  | "codex"
  | "opencode"
  | "agy"
  | "qoder"
  | "codebuddy"
  | "pi"
  | "grok"
  | "dsh"
  | "gemini"
  | "copilot";

/** 支持官方品牌 Logo 渲染的模型家族标识 */
export type ModelBrandId =
  | "claude"
  | "openai"
  | "gemini"
  | "gemma"
  | "deepseek"
  | "grok"
  | "qwen"
  | "glm"
  | "kimi"
  | "minimax"
  | "llama"
  | "mistral"
  | "hunyuan"
  | "doubao"
  | "stepfun"
  | "mimo"
  | "yi"
  | "cohere"
  | "nova"
  | "perplexity"
  | "spark"
  | "baichuan"
  | "wenxin";

/** 根据运行时 ID 解析其品牌图标标识（未命中返回 null） */
export function resolveRuntimeBrand(
  runtimeId?: string | null
): RuntimeBrandId | null {
  const lower = (runtimeId ?? "").trim().toLowerCase();
  if (!lower) return null;
  if (lower.includes("claude")) return "claude";
  if (lower.includes("codex") || lower.includes("openai")) return "codex";
  if (lower.includes("opencode")) return "opencode";
  if (lower === "agy" || lower.includes("antigravity")) return "agy";
  if (lower.includes("qoder")) return "qoder";
  if (lower.includes("codebuddy")) return "codebuddy";
  if (lower === "pi") return "pi";
  if (lower.includes("grok")) return "grok";
  if (lower === "dsh" || lower.includes("deepseek")) return "dsh";
  if (lower === "gemini" || lower.includes("gemini-cli")) return "gemini";
  if (lower.includes("copilot")) return "copilot";
  return null;
}

/** 对单段模型名文本做精确品牌匹配（严格边界约束，避免子串误伤） */
function matchModelBrandSegment(text: string): ModelBrandId | null {
  const s = text.trim().toLowerCase();
  if (!s) return null;

  if (
    s.includes("claude") ||
    /(^|[^a-z0-9])(sonnet|opus|haiku|fable|mythos)($|[^a-z])/.test(s)
  ) {
    return "claude";
  }
  if (
    s.includes("deepseek")
  ) {
    return "deepseek";
  }
  if (
    s.includes("gpt") ||
    s.includes("chatgpt") ||
    /(^|[^a-z0-9])codex($|[^a-z0-9])/.test(s) ||
    /(^|[^a-z0-9])o[134]($|[^a-z0-9])/.test(s)
  ) {
    return "openai";
  }
  if (s.includes("gemma")) {
    return "gemma";
  }
  if (
    s.includes("gemini") ||
    /(^|[^a-z0-9])(veo|imagen|palm)($|[^a-z])/.test(s)
  ) {
    return "gemini";
  }
  if (
    s.includes("grok") ||
    /(^|[^a-z0-9])xai($|[^a-z0-9])/.test(s)
  ) {
    return "grok";
  }
  if (
    s.includes("qwen") ||
    /(^|[^a-z0-9])(qwq|qvq|tongyi)($|[^a-z])/.test(s) ||
    s.includes("通义")
  ) {
    return "qwen";
  }
  if (
    s.includes("chatglm") ||
    s.includes("codegeex") ||
    s.includes("zhipu") ||
    s.includes("智谱") ||
    /(^|[^a-z0-9])(glm|z-ai|z\.ai|zai)($|[^a-z])/.test(s)
  ) {
    return "glm";
  }
  if (s.includes("kimi") || s.includes("moonshot")) {
    return "kimi";
  }
  if (
    s.includes("minimax") ||
    /(^|[^a-z0-9])abab[0-9]/.test(s)
  ) {
    return "minimax";
  }
  if (s.includes("llama")) {
    return "llama";
  }
  if (
    s.includes("mistral") ||
    s.includes("mixtral") ||
    s.includes("codestral") ||
    s.includes("devstral") ||
    s.includes("pixtral") ||
    s.includes("ministral")
  ) {
    return "mistral";
  }
  if (
    s.includes("hunyuan") ||
    s.includes("混元") ||
    /(^|[^a-z0-9])hy($|[^a-z])/.test(s)
  ) {
    return "hunyuan";
  }
  if (
    s.includes("xiaomi") ||
    s.includes("小米") ||
    /(^|[^a-z0-9])mimo($|[^a-z])/.test(s)
  ) {
    return "mimo";
  }
  if (
    s.includes("doubao") ||
    s.includes("豆包") ||
    /(^|[^a-z0-9])seed-[0-9]/.test(s)
  ) {
    return "doubao";
  }
  if (
    s.includes("stepfun") ||
    /(^|[^a-z0-9])step-[0-9]/.test(s)
  ) {
    return "stepfun";
  }
  if (
    s.includes("01-ai") ||
    /(^|[^a-z0-9])yi-[a-z0-9]/.test(s)
  ) {
    return "yi";
  }
  if (
    s.includes("cohere") ||
    /(^|[^a-z0-9])command-[ar]/.test(s)
  ) {
    return "cohere";
  }
  if (
    /(^|[^a-z0-9])nova-(micro|lite|pro|premier|2)($|[^a-z])/.test(s)
  ) {
    return "nova";
  }
  if (
    s.includes("perplexity") ||
    /(^|[^a-z0-9])sonar($|[^a-z])/.test(s)
  ) {
    return "perplexity";
  }
  if (
    s.includes("baichuan") ||
    s.includes("百川")
  ) {
    return "baichuan";
  }
  if (
    s.includes("wenxin") ||
    s.includes("ernie") ||
    s.includes("文心")
  ) {
    return "wenxin";
  }
  if (
    s.includes("星火") ||
    /(^|[^a-z0-9])spark(desk|-lite|-pro|-max|-ultra|-4)($|[^a-z])/.test(s)
  ) {
    return "spark";
  }
  // 兜底：仅在具体模型家族名未命中时，检查显式厂商名
  if (/(^|[^a-z0-9])anthropic($|[^a-z0-9])/.test(s)) return "claude";
  if (/(^|[^a-z0-9])openai($|[^a-z0-9])/.test(s)) return "openai";
  return null;
}

/**
 * 仅根据模型 ID 与模型名称匹配模型品牌 Logo 标识（绝不回退运行时，未匹配返回 `null`）。
 * 含路由商路径前缀时（如 `google-vertex/claude-sonnet-4-6`）优先按末段模型名匹配。
 */
export function resolveModelBrand(
  modelId?: string | null,
  modelName?: string | null
): ModelBrandId | null {
  const candidates: string[] = [];
  const rawId = (modelId ?? "").trim();
  const rawName = (modelName ?? "").trim();

  if (rawId) {
    // 优先尝试剥离 `/` 后的末段模型名，避免路由前缀（如 vertex / bedrock / openrouter）干扰
    const slashIdx = rawId.lastIndexOf("/");
    if (slashIdx >= 0 && slashIdx + 1 < rawId.length) {
      candidates.push(rawId.slice(slashIdx + 1));
    }
    candidates.push(rawId);
  }
  if (rawName && rawName !== rawId) {
    candidates.push(rawName);
  }

  for (const cand of candidates) {
    const matched = matchModelBrandSegment(cand);
    if (matched) return matched;
  }
  return null;
}

/** 运行时品牌到同源模型品牌的映射（用于复合展示时避免相邻渲染两个完全相同的 Logo） */
const RUNTIME_TO_SAME_MODEL_BRAND: Partial<Record<RuntimeBrandId, ModelBrandId>> = {
  claude: "claude",
  codex: "openai",
  dsh: "deepseek",
  grok: "grok",
  gemini: "gemini",
};

/** 判断指定运行时与模型是否共享同一个品牌矢量图标 */
export function isSameBrandAsRuntime(
  runtimeId?: string | null,
  modelId?: string | null,
  modelName?: string | null
): boolean {
  const rtBrand = resolveRuntimeBrand(runtimeId);
  const modelBrand = resolveModelBrand(modelId, modelName);
  if (!rtBrand || !modelBrand) return false;
  return RUNTIME_TO_SAME_MODEL_BRAND[rtBrand] === modelBrand;
}

export interface EffectiveNodeRuntimeInfo {
  /** 实际生效的运行时 ID；设置为跟随且当前不确定时为 `null` */
  runtimeId: string | null;
  /** 界面展示名（具体运行时经友好名映射，不确定时为「跟随会话」） */
  displayName: string;
  /** 是否处于跟随会话且运行时尚未确定的状态 */
  isFollow: boolean;
}

function cleanConcreteRuntimeId(raw?: string | null): string | null {
  const trimmed = (raw ?? "").trim();
  if (!trimmed || trimmed.toLowerCase() === "default") return null;
  return trimmed;
}

/**
 * 解析工作流节点卡片实际生效的运行时（与后端继承瀑布一致：节点覆写 > 模板声明 > Agent 绑定 > 工作流共享 > 会话默认）。
 * 当全部未指定具体运行时时返回 `isFollow: true` 与 `runtimeId: null`。
 */
export function resolveNodeEffectiveRuntime(params: {
  nodeRuntime?: string | null;
  specRuntime?: string | null;
  agentRuntime?: string | null;
  sharedRuntime?: string | null;
  sessionRuntime?: string | null;
  runtimeConfigs?: readonly RuntimeView[];
  followLabel?: string;
}): EffectiveNodeRuntimeInfo {
  const resolvedId =
    cleanConcreteRuntimeId(params.nodeRuntime) ??
    cleanConcreteRuntimeId(params.specRuntime) ??
    cleanConcreteRuntimeId(params.agentRuntime) ??
    cleanConcreteRuntimeId(params.sharedRuntime) ??
    cleanConcreteRuntimeId(params.sessionRuntime);

  if (!resolvedId) {
    return {
      runtimeId: null,
      displayName: params.followLabel ?? "跟随会话",
      isFollow: true,
    };
  }

  return {
    runtimeId: resolvedId,
    displayName: resolveRuntimeDisplayName(params.runtimeConfigs, resolvedId),
    isFollow: false,
  };
}

export interface NodeCardRuntimeModelMeta {
  runtimeId: string | null;
  runtimeDisplay: string;
  isFollowRuntime: boolean;
  modelId: string | null;
  modelDisplay?: string;
}

/** 一次解析工作流节点卡片所需的运行时与模型展示元数据（供工坊、预览与运行态画布共用） */
export function resolveNodeCardRuntimeModelMeta(params: {
  nodeRuntime?: string | null;
  specRuntime?: string | null;
  agentRuntime?: string | null;
  sharedRuntime?: string | null;
  sessionRuntime?: string | null;
  nodeModel?: string | null;
  specModel?: string | null;
  agentModel?: string | null;
  sharedModel?: string | null;
  runtimeConfigs?: readonly RuntimeView[];
}): NodeCardRuntimeModelMeta {
  const effectiveRt = resolveNodeEffectiveRuntime({
    nodeRuntime: params.nodeRuntime,
    specRuntime: params.specRuntime,
    agentRuntime: params.agentRuntime,
    sharedRuntime: params.sharedRuntime,
    sessionRuntime: params.sessionRuntime,
    runtimeConfigs: params.runtimeConfigs,
  });
  const modelId =
    params.nodeModel ?? params.specModel ?? params.agentModel ?? params.sharedModel ?? null;
  const modelInfo = modelId
    ? resolveModelDisplayInfo(params.runtimeConfigs, effectiveRt.runtimeId, modelId)
    : null;
  return {
    runtimeId: effectiveRt.runtimeId,
    runtimeDisplay: effectiveRt.displayName,
    isFollowRuntime: effectiveRt.isFollow,
    modelId,
    modelDisplay: modelInfo?.label,
  };
}

/** 快捷解析编排工坊 / 预览画布单节点的运行时与模型卡片元数据 */
export function resolveStudioNodeCardMeta(
  node: {
    runtime?: string | null;
    model?: string | null;
    workflow?: { orchestrator?: { runtime?: string | null; model?: string | null } };
  },
  isWorkflow: boolean,
  agent: { runtime_id?: string | null; model_id?: string | null } | null | undefined,
  shared: { runtime?: string | null; model?: string | null } | null | undefined,
  runtimeConfigs?: readonly RuntimeView[]
): NodeCardRuntimeModelMeta {
  return resolveNodeCardRuntimeModelMeta({
    nodeRuntime: isWorkflow ? node.workflow?.orchestrator?.runtime : node.runtime,
    agentRuntime: agent?.runtime_id,
    sharedRuntime: shared?.runtime,
    nodeModel: isWorkflow ? node.workflow?.orchestrator?.model : node.model,
    agentModel: agent?.model_id,
    sharedModel: shared?.model,
    runtimeConfigs,
  });
}
