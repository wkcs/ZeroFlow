import type {
  CSSProperties,
  KeyboardEvent,
  MouseEvent as ReactMouseEvent,
  PointerEvent as ReactPointerEvent,
  ReactNode,
} from "react";
import { useWindowDragHandlers } from "./WindowChrome";

export interface SheetProps {
  children: ReactNode;
  className?: string;
  style?: CSSProperties;
  ariaLabel?: string;
}

/**
 * Kettu 式内嵌圆角纸页容器（Inset Rounded Sheet）：
 * 坐落于窗口底座 --zf-bg-app 之上，以 16px 圆角与极细发丝描边自然托起主工作区。
 */
export function Sheet({ children, className = "", style, ariaLabel }: SheetProps) {
  return (
    <section
      className={`zf-sheet ${className}`.trim()}
      style={style}
      aria-label={ariaLabel}
    >
      {children}
    </section>
  );
}

export interface SheetHeaderProps {
  /** 侧栏收起态时由外壳注入的展开侧栏按钮等前置槽位 */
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
  /** 是否去掉底部分隔线 */
  borderless?: boolean;
  className?: string;
}

/**
 * 统一圆角 Sheet 顶栏（44px 高）：
 * 内置 Tauri 原生拖拽与双击最大化双保险，替代原全局横贯顶栏。
 */
export function SheetHeader({
  leadingSlot,
  title,
  subtitle,
  left,
  right,
  children,
  reserveWindowControls = false,
  borderless = false,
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
 * 双圆角 Sheet 之间的 8px 透明拖拽缝隙：
 * 默认安静隐藏，悬停或拖拽时在缝隙正中浮现柔和圆角握把指示条。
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
