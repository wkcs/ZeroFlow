import type { ReactNode } from "react";
import { HorizontalScrollStrip } from "./HorizontalScrollStrip";

export interface PageHeaderProps {
  left?: ReactNode;
  right?: ReactNode;
  className?: string;
}

/** 统一页面顶部单行工具栏，确保全站控件基线对齐、32px 等高、窄屏支持标签栏式横向滚动，并透传顶栏拖拽区域 */
export function PageHeader({ left, right, className = "" }: PageHeaderProps) {
  return (
    <HorizontalScrollStrip
      className={`zf-page-header-strip ${className}`.trim()}
      trackClassName="zf-page-header-track"
    >
      <header className="zf-view-header" data-tauri-drag-region>
        <div className="zf-view-title-group" data-tauri-drag-region>
          {left}
        </div>
        {right && (
          <div className="zf-view-actions" data-tauri-drag-region>
            {right}
          </div>
        )}
      </header>
    </HorizontalScrollStrip>
  );
}
