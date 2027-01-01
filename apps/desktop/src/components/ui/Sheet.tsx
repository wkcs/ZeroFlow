import {
  Children,
  Fragment,
  isValidElement,
  type CSSProperties,
  type KeyboardEvent,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactElement,
  type ReactNode,
} from "react";
import { useWindowDragHandlers } from "./WindowChrome";

export interface SheetProps {
  children: ReactNode;
  className?: string;
  paperClassName?: string;
  style?: CSSProperties;
  ariaLabel?: string;
}

/** 递归展开 Fragment，便于在条件渲染块中准确识别外置的 SheetHeader */
function flattenSheetChildren(nodes: ReactNode): ReactNode[] {
  const result: ReactNode[] = [];
  Children.forEach(nodes, (child) => {
    if (child === null || child === undefined || typeof child === "boolean") {
      return;
    }
    if (isValidElement<{ children?: ReactNode }>(child) && child.type === Fragment) {
      result.push(...flattenSheetChildren(child.props.children));
      return;
    }
    result.push(child);
  });
  return result;
}

function isSheetHeaderElement(node: ReactNode): node is ReactElement<SheetHeaderProps> {
  if (!isValidElement(node)) return false;
  const elType = node.type as { displayName?: string };
  return elType === SheetHeader || elType?.displayName === "SheetHeader";
}

/**
 * 「底座标题行 + 下浮圆角纸页」（Desk & Below-Titlebar Sheet）：
 * - SheetHeader 自动外置并坐落于顶部 44px 窗口底座 --zf-bg-app 之上（无底边横线）；
 * - 其余内容自动收入 .zf-sheet-paper 圆角白纸（从标题行正下方浮起），彻底消灭十字分割线。
 */
export function Sheet({
  children,
  className = "",
  paperClassName = "",
  style,
  ariaLabel,
}: SheetProps) {
  const flat = flattenSheetChildren(children);
  const headers: ReactNode[] = [];
  const bodyNodes: ReactNode[] = [];

  for (const node of flat) {
    if (headers.length === 0 && isSheetHeaderElement(node)) {
      headers.push(node);
    } else {
      bodyNodes.push(node);
    }
  }

  return (
    <section
      className={`zf-sheet ${className}`.trim()}
      style={style}
      aria-label={ariaLabel}
    >
      {headers}
      <div className={`zf-sheet-paper ${paperClassName}`.trim()}>{bodyNodes}</div>
    </section>
  );
}

export interface SheetHeaderProps {
  /** 侧栏收起态时由外壳注入的左上角安全占位槽位 */
  leadingSlot?: ReactNode;
  /** 左侧标题（传入自定义 left 时可省略） */
  title?: ReactNode;
  /** 左侧可选副标题或状态徽标 */
  subtitle?: ReactNode;
  /** 左侧自定义内容区 */
  left?: ReactNode;
  /** 右侧操作区 */
  right?: ReactNode;
  /** 覆盖整个头部的自定义内容（如多标签浏览器标签栏） */
  children?: ReactNode;
  /** 为 Windows / Linux 右上角悬置窗口控制按钮预留右侧安全宽度 */
  reserveWindowControls?: boolean;
  /** 保留向后兼容，外置底座标题行默认无底边横线 */
  borderless?: boolean;
  className?: string;
}

/**
 * 坐落于窗口底座上的 44px 外置标题行：
 * 内置 Tauri 原生拖拽与双击最大化双保险，不绘制破坏纸页圆角的底边横线。
 */
export function SheetHeader({
  leadingSlot,
  title,
  subtitle,
  left,
  right,
  children,
  reserveWindowControls = false,
  borderless = true,
  className = "",
}: SheetHeaderProps) {
  const dragHandlers = useWindowDragHandlers();

  return (
    <header
      className={[
        "zf-sheet-header",
        reserveWindowControls ? "is-reserve-win-controls" : "",
        borderless ? "is-borderless" : "",
        className,
      ]
        .filter(Boolean)
        .join(" ")}
      data-tauri-drag-region
      onMouseDown={dragHandlers.onMouseDown}
    >
      {children ? (
        <>
          {leadingSlot && <div className="zf-sheet-header-leading">{leadingSlot}</div>}
          {children}
        </>
      ) : (
        <>
          <div className="zf-sheet-header-left" data-tauri-drag-region>
            {leadingSlot && <div className="zf-sheet-header-leading">{leadingSlot}</div>}
            {left ?? (
              <div className="zf-sheet-header-titles" data-tauri-drag-region>
                {title && <span className="zf-sheet-header-title">{title}</span>}
                {subtitle && <span className="zf-sheet-header-subtitle">{subtitle}</span>}
              </div>
            )}
          </div>
          {right && (
            <div className="zf-sheet-header-right" data-tauri-drag-region>
              {right}
            </div>
          )}
        </>
      )}
    </header>
  );
}

SheetHeader.displayName = "SheetHeader";

export interface SheetSplitResizerProps {
  active?: boolean;
  title?: string;
  ariaLabel?: string;
  ariaValueNow?: number;
  ariaValueMin?: number;
  ariaValueMax?: number;
  onMouseDown?: (e: ReactMouseEvent<HTMLDivElement>) => void;
  onPointerDown?: (e: ReactPointerEvent<HTMLDivElement>) => void;
  onDoubleClick?: () => void;
  onKeyDown?: (e: KeyboardEvent<HTMLDivElement>) => void;
  className?: string;
}

/**
 * 双圆角纸页之间的 8px 透明拖拽缝隙：
 * 默认安静隐藏，悬停或拖拽时在两张圆角纸页中点浮现柔和圆角握把指示条。
 */
export function SheetSplitResizer({
  active = false,
  title = "拖拽调整宽度（双击重置）",
  ariaLabel = "调整分栏宽度",
  ariaValueNow,
  ariaValueMin,
  ariaValueMax,
  onMouseDown,
  onPointerDown,
  onDoubleClick,
  onKeyDown,
  className = "",
}: SheetSplitResizerProps) {
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={ariaLabel}
      aria-valuenow={ariaValueNow}
      aria-valuemin={ariaValueMin}
      aria-valuemax={ariaValueMax}
      tabIndex={0}
      title={title}
      className={`zf-sheet-resizer ${active ? "is-active" : ""} ${className}`.trim()}
      onMouseDown={onMouseDown}
      onPointerDown={onPointerDown}
      onDoubleClick={onDoubleClick}
      onKeyDown={onKeyDown}
    >
      <span className="zf-sheet-resizer-pill" aria-hidden="true" />
    </div>
  );
}
