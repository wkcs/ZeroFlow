import type { SettingsSection } from "../views/SettingsView";

export interface SettingsSectionMeta {
  id: SettingsSection;
  label: string;
  group: string;
  keywords: string;
}

/** 按设置分区标题、分组名称或中英文关键词进行大小写不敏感过滤。 */
export function filterSettingsSections<T extends SettingsSectionMeta>(
  items: readonly T[],
  query: string
): T[] {
  const needle = query.trim().toLowerCase();
  if (!needle) return [...items];
  return items.filter(
    (item) =>
      item.label.toLowerCase().includes(needle) ||
      item.group.toLowerCase().includes(needle) ||
      item.keywords.toLowerCase().includes(needle)
  );
}
