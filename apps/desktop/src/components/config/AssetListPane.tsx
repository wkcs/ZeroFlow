import { useMemo, type CSSProperties, type ReactNode } from "react";
import { Search } from "lucide-react";
import {
  EmptyState,
  Input,
  ListGroup,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
} from "../ui";
import {
  ASSET_ORIGIN_ORDER,
  countAssetsByOrigin,
  groupAssetsByOrigin,
  type AssetOrigin,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "./assetOrigin";

interface AssetListPaneProps<T> {
  /** 面板标题 */
  title: ReactNode;
  /** 标题图标 */
  icon: ReactNode;
  /** 标题栏右侧操作区（同步 / 导入 / 新建等统一收口于此） */
  headerActions?: ReactNode;
  /** 全量未按来源过滤（但可先保留原全集，供来源统计与搜索） */
  items: readonly T[];
  /** 搜索关键词 */
  query: string;
  onQueryChange: (next: string) => void;
  searchPlaceholder: string;
  /** 判断条目是否命中搜索词 */
  matchesQuery: (item: T, normalizedQuery: string) => boolean;
  /** 来源筛选状态 */
  originFilter: AssetOriginFilter;
  onOriginFilterChange: (next: AssetOriginFilter) => void;
  /** 可选：即使当前数量为 0 也始终展示在来源分段条中的来源列表 */
  alwaysShowOrigins?: readonly AssetOrigin[];
  /** 可选：置于来源筛选条下方的附加筛选/分组插槽（例如模板类型筛选） */
  extraFilterSlot?: ReactNode;
  /** 可选：自定义分组覆盖（如模板按业务类型分组） */
  customSections?: Array<{ key: string; title: string; items: T[] }>;
  /** 判定条目的统一来源层与插件 ID */
  getOrigin: (item: T) => AssetOrigin;
  getPluginId: (item: T) => string | null;
  /** 来源中文/英文文案 */
  originLabels: AssetOriginLabels;
  /** 单条列表项渲染 */
  renderItem: (item: T, origin: AssetOrigin) => ReactNode;
  /** 空态配置 */
  emptyIcon: ReactNode;
  emptyTitle: string;
  emptyDescription?: string;
  /** 可选自定义面板样式（例如可拖拽宽度） */
  panelClassName?: string;
  panelStyle?: CSSProperties;
  bodyClassName?: string;
}

/**
 * 统一资产控制面板：
 * 角色列表、技能库列表、MCP 列表、工作流列表、模板列表共享完全一致的
 *「标题操作栏 + 搜索框 + 四层来源筛选 + 分组整理（支持按来源/按类型）」结构。
 */
export function AssetListPane<T>({
  title,
  icon,
  headerActions,
  items,
  query,
  onQueryChange,
  searchPlaceholder,
  matchesQuery,
  originFilter,
  onOriginFilterChange,
  alwaysShowOrigins,
  extraFilterSlot,
  customSections,
  getOrigin,
  getPluginId,
  originLabels,
  renderItem,
  emptyIcon,
  emptyTitle,
  emptyDescription,
  panelClassName,
  panelStyle,
  bodyClassName,
}: AssetListPaneProps<T>) {
  const counts = useMemo(
    () => countAssetsByOrigin(items, getOrigin),
    [items, getOrigin]
  );

  const filterOptions = useMemo(() => {
    const opts: Array<{ value: AssetOriginFilter; label: string; count: number }> = [
      { value: "all", label: originLabels.all, count: items.length },
    ];
    for (const origin of ASSET_ORIGIN_ORDER) {
      const count = counts[origin];
      const forceShow = alwaysShowOrigins?.includes(origin) ?? false;
      if (count > 0 || originFilter === origin || forceShow) {
        opts.push({ value: origin, label: originLabels[origin], count });
      }
    }
    return opts;
  }, [alwaysShowOrigins, counts, items.length, originFilter, originLabels]);

  const queryMatched = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter((item) => matchesQuery(item, q));
  }, [items, query, matchesQuery]);

  const sections = useMemo(() => {
    if (customSections) {
      return customSections.map((sec) => ({
        key: sec.key,
        origin: "custom" as AssetOrigin,
        title: sec.title,
        items: sec.items,
      }));
    }
    return groupAssetsByOrigin(
      queryMatched,
      originFilter,
      getOrigin,
      getPluginId,
      originLabels
    );
  }, [customSections, queryMatched, originFilter, getOrigin, getPluginId, originLabels]);

  const totalVisible = useMemo(
    () => sections.reduce((sum, sec) => sum + sec.items.length, 0),
    [sections]
  );

  // 仅按来源单选非插件来源时平铺展示；使用自定义类型分组时始终展示分组标题
  const flatSingleOrigin = !customSections && originFilter !== "all" && originFilter !== "plugin";
  const showOriginBar = alwaysShowOrigins ? filterOptions.length >= 2 : filterOptions.length > 2;

  return (
    <Panel className={panelClassName} style={panelStyle}>
      <PanelHeader
        title={
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
            <span className="zf-truncate">{title}</span>
            <span className="zf-settings-tab-count zf-tabular">{items.length}</span>
          </span>
        }
        icon={icon}
        actions={headerActions}
      />
      <PanelBody className={bodyClassName} style={{ gap: 8 }}>
        <Input
          leftIcon={<Search size={14} strokeWidth={1.5} />}
          placeholder={searchPlaceholder}
          value={query}
          onChange={(e) => onQueryChange(e.target.value)}
        />

        {showOriginBar && (
          <SegmentedControl<AssetOriginFilter>
            fullWidth
            size="sm"
            value={originFilter}
            onChange={onOriginFilterChange}
            options={filterOptions.map(({ value, label }) => ({ value, label }))}
          />
        )}

        {extraFilterSlot}

        {totalVisible === 0 ? (
          <EmptyState
            icon={emptyIcon}
            title={emptyTitle}
            description={emptyDescription}
          />
        ) : flatSingleOrigin ? (
          <div className="zf-agent-list">
            {sections.flatMap((sec) =>
              sec.items.map((item) => renderItem(item, getOrigin(item)))
            )}
          </div>
        ) : (
          <div className="zf-skill-groups">
            {sections.map((sec) => (
              <ListGroup key={sec.key} title={sec.title} count={sec.items.length}>
                {sec.items.map((item) => renderItem(item, getOrigin(item)))}
              </ListGroup>
            ))}
          </div>
        )}
      </PanelBody>
    </Panel>
  );
}
