import type { RuntimeView } from "../types";

export interface ResolvedModelDisplayInfo {
  /** 用于界面直接展示的名称（优先友好名，未命中时回退原始 ID） */
  label: string;
  /** 是否命中了扫描缓存中的友好展示名 */
  isFriendly: boolean;
  /** 悬浮提示文案：友好名与原始 ID 不同时保留 `友好名 (原始ID)` 便于排错 */
  tooltip: string;
}

/**
 * 从运行时配置列表中解析运行时的友好展示名；
 * 若未命中则回退为原始 `runtimeId`。
 */
export function resolveRuntimeDisplayName(
  runtimeConfigs: readonly RuntimeView[] | undefined,
  runtimeId: string
): string {
  const raw = runtimeId.trim();
  if (!raw || !runtimeConfigs || runtimeConfigs.length === 0) {
    return runtimeId;
  }
  const rt = runtimeConfigs.find((item) => item.runtime_id === raw);
  const display = rt?.display_name?.trim() || rt?.scan?.display_name?.trim();
  return display || runtimeId;
}

/**
 * 从运行时探测缓存（`rt.scan.models`）解析模型的友好展示信息：
 * 1. 优先在 `runtimeId` 对应运行时的扫描模型列表中精确匹配 `m.id === modelId`；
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

  const targetRt = runtimeId
    ? runtimeConfigs.find((item) => item.runtime_id === runtimeId.trim())
    : undefined;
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
