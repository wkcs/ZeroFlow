import type { ReactNode } from "react";
import { splitNamespacedId } from "../studio/studioModel";
import type {
  AgentProfile,
  AssetTemplate,
  AssetWorkflow,
  SharedMcpServer,
  SharedSkill,
} from "../../types";

/** 统一资产 4 层来源模型（顺序即默认列表展示优先级） */
export type AssetOrigin = "custom" | "local" | "plugin" | "builtin";

export type AssetOriginFilter = "all" | AssetOrigin;

export const ASSET_ORIGIN_ORDER: readonly AssetOrigin[] = [
  "custom",
  "local",
  "plugin",
  "builtin",
];

/** 统一来源展示配置（由 i18n 传入文案后构造） */
export interface AssetOriginLabels {
  all: string;
  custom: string;
  local: string;
  plugin: string;
  builtin: string;
}

/** 统一判断某来源是否为严格只读（核心内置与插件提供均为只读，支持一键派生副本） */
export function isReadonlyOrigin(origin: AssetOrigin): boolean {
  return origin === "builtin" || origin === "plugin";
}

/** 判定 Agent 的统一来源层 */
export function getAgentOrigin(agent: Pick<AgentProfile, "id" | "source" | "plugin_id">): AssetOrigin {
  if (agent.source === "plugin" || Boolean(agent.plugin_id) || agent.id.includes(":")) {
    return "plugin";
  }
  if (agent.source === "builtin") {
    return "builtin";
  }
  if (agent.source === "agents_home" || agent.source.startsWith("imported_")) {
    return "local";
  }
  return "custom";
}

/** 判定 Skill 的统一来源层 */
export function getSkillOrigin(skill: Pick<SharedSkill, "id" | "source" | "plugin_id">): AssetOrigin {
  if (skill.source === "plugin" || Boolean(skill.plugin_id) || skill.id.includes(":")) {
    return "plugin";
  }
  if (skill.source === "builtin") {
    return "builtin";
  }
  if (skill.source === "agents_home" || skill.source.startsWith("imported_")) {
    return "local";
  }
  return "custom";
}

/** 判定 MCP 服务的统一来源层 */
export function getMcpOrigin(mcp: Pick<SharedMcpServer, "id" | "source" | "plugin_id">): AssetOrigin {
  if (mcp.source === "plugin" || Boolean(mcp.plugin_id) || mcp.id.includes(":")) {
    return "plugin";
  }
  if (mcp.id === "zeroflow-ui" || mcp.id === "zeroflow-core" || mcp.source === "builtin") {
    return "builtin";
  }
  if (mcp.source === "agents_home" || mcp.source.startsWith("imported_")) {
    return "local";
  }
  return "custom";
}

/** 判定工作流资产的统一来源层 */
export function getWorkflowOrigin(
  wf: Pick<AssetWorkflow, "id" | "source_kind" | "plugin_id">
): AssetOrigin {
  if (
    Boolean(wf.plugin_id) ||
    wf.source_kind === "official_plugin" ||
    wf.source_kind === "imported_plugin" ||
    wf.id.includes(":")
  ) {
    return "plugin";
  }
  if (wf.source_kind === "builtin") {
    return "builtin";
  }
  return "custom";
}

/** 判定交付模板的统一来源层 */
export function getTemplateOrigin(
  tpl: Pick<AssetTemplate, "id" | "source_kind" | "plugin_id">
): AssetOrigin {
  if (
    Boolean(tpl.plugin_id) ||
    tpl.source_kind === "official_plugin" ||
    tpl.source_kind === "imported_plugin" ||
    tpl.id.includes(":")
  ) {
    return "plugin";
  }
  if (tpl.source_kind === "builtin") {
    return "builtin";
  }
  return "custom";
}

/** 提取资产所属插件 ID（优先显式字段，其次回退到命名空间前缀） */
export function resolveAssetPluginId(
  id: string,
  pluginId?: string | null
): string | null {
  if (pluginId && pluginId.trim()) return pluginId.trim();
  return splitNamespacedId(id).namespace;
}

/** 本机同步来源的简短展示标签（如 `.agents`、`Claude`、`Codex`） */
export function getLocalSourceShortLabel(source: string): string | null {
  switch (source) {
    case "agents_home":
      return ".agents";
    case "imported_claude":
      return "Claude";
    case "imported_codex":
      return "Codex";
    default:
      return null;
  }
}

/** 统一来源徽标语义变体 */
export function getOriginBadgeVariant(
  origin: AssetOrigin
): "ok" | "accent" | "info" | "neutral" {
  switch (origin) {
    case "custom":
      return "ok";
    case "local":
      return "accent";
    case "plugin":
      return "info";
    case "builtin":
      return "neutral";
  }
}

export interface GroupedAssetSection<T> {
  key: string;
  origin: AssetOrigin;
  pluginId?: string;
  title: string;
  items: T[];
}

/**
 * 统一分组整理引擎：
 * - `all` 模式下按 `自定义 → 本机同步 → 插件提供（按 plugin_id 自动二级归组）→ 核心内置` 分组；
 * - `plugin` 模式下按 `plugin_id` 分组；
 * - 其他单选模式下返回单一平铺区段（标题留空，由调用方决定是否包 ListGroup）。
 */
export function groupAssetsByOrigin<T>(
  items: readonly T[],
  filter: AssetOriginFilter,
  getOrigin: (item: T) => AssetOrigin,
  getPluginId: (item: T) => string | null,
  labels: AssetOriginLabels
): GroupedAssetSection<T>[] {
  const sections: GroupedAssetSection<T>[] = [];

  const pushPluginGroups = (pluginItems: T[]) => {
    if (pluginItems.length === 0) return;
    const byPlugin = new Map<string, T[]>();
    for (const item of pluginItems) {
      const pid = getPluginId(item) ?? "__unknown__";
      const list = byPlugin.get(pid);
      if (list) list.push(item);
      else byPlugin.set(pid, [item]);
    }
    const sortedKeys = Array.from(byPlugin.keys()).sort((a, b) => a.localeCompare(b));
    for (const pid of sortedKeys) {
      const groupItems = byPlugin.get(pid)!;
      sections.push({
        key: `plugin:${pid}`,
        origin: "plugin",
        pluginId: pid === "__unknown__" ? undefined : pid,
        title: pid === "__unknown__" ? labels.plugin : `${labels.plugin} · ${pid}`,
        items: groupItems,
      });
    }
  };

  if (filter === "plugin") {
    pushPluginGroups(items.filter((it) => getOrigin(it) === "plugin"));
    return sections;
  }

  if (filter !== "all") {
    const matched = items.filter((it) => getOrigin(it) === filter);
    if (matched.length > 0) {
      sections.push({
        key: filter,
        origin: filter,
        title: labels[filter],
        items: matched,
      });
    }
    return sections;
  }

  for (const origin of ASSET_ORIGIN_ORDER) {
    const matched = items.filter((it) => getOrigin(it) === origin);
    if (matched.length === 0) continue;
    if (origin === "plugin") {
      pushPluginGroups(matched);
    } else {
      sections.push({
        key: origin,
        origin,
        title: labels[origin],
        items: matched,
      });
    }
  }

  return sections;
}

/** 统一统计各来源数量（用于顶部 SegmentedControl 动态显隐） */
export function countAssetsByOrigin<T>(
  items: readonly T[],
  getOrigin: (item: T) => AssetOrigin
): Record<AssetOrigin, number> {
  const counts: Record<AssetOrigin, number> = {
    custom: 0,
    local: 0,
    plugin: 0,
    builtin: 0,
  };
  for (const item of items) {
    counts[getOrigin(item)] += 1;
  }
  return counts;
}

/** 统一命名空间 ID 渲染（淡化 `plugin:` 前缀、突出本地 ID） */
export function renderNamespacedId(id: string): ReactNode {
  const { namespace, localId } = splitNamespacedId(id);
  if (!namespace) {
    return <span className="zf-mono">{id}</span>;
  }
  return (
    <span className="zf-ns-chip zf-mono" title={id}>
      <span className="zf-ns-prefix">{namespace}:</span>
      <span>{localId}</span>
    </span>
  );
}
