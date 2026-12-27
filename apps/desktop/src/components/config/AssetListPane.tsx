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
 * 角色列表、技能库列表、MCP 列表、工作流列表共享完全一致的
 *「标题操作栏 + 搜索框 + 四层来源筛选 + 分组整理（插件按包二级归组）」结构。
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
      if (count > 0 || originFilter === origin) {
        opts.push({ value: origin, label: originLabels[origin], count });
      }
    }
    return opts;
  }, [counts, items.length, originFilter, originLabels]);

  const queryMatched = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return items;
    return items.filter((item) => matchesQuery(item, q));
  }, [items, query, matchesQuery]);

  const sections = useMemo(
    () =>
      groupAssetsByOrigin(
        queryMatched,
        originFilter,
        getOrigin,
        getPluginId,
        originLabels
      ),
    [queryMatched, originFilter, getOrigin, getPluginId, originLabels]
  );

  const totalVisible = useMemo(
    () => sections.reduce((sum, sec) => sum + sec.items.length, 0),
    [sections]
  );

  // 单选非插件来源时不再套多余的一层同名分组标题，保持清爽
  const flatSingleOrigin = originFilter !== "all" && originFilter !== "plugin";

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

        {filterOptions.length > 2 && (
          <SegmentedControl<AssetOriginFilter>
            fullWidth
            size="sm"
            value={originFilter}
            onChange={onOriginFilterChange}
            options={filterOptions.map(({ value, label }) => ({ value, label }))}
          />
        )}

        {totalVisible === 0 ? (
          <EmptyState
            icon={emptyIcon}
            title={emptyTitle}
            description={emptyDescription}
          />
        ) : flatSingleOrigin ? (
          <div className="zf-agent-list">
            {sections.flatMap((sec) =>
              sec.items.map((item) => renderItem(item, sec.origin))
            )}
          </div>
        ) : (
          <div className="zf-skill-groups">
            {sections.map((sec) => (
              <ListGroup key={sec.key} title={sec.title} count={sec.items.length}>
                {sec.items.map((item) => renderItem(item, sec.origin))}
              </ListGroup>
            ))}
          </div>
        )}
      </PanelBody>
    </Panel>
  );
}
