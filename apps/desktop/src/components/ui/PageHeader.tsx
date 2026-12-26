import type { ReactNode } from "react";

export interface PageHeaderProps {
  left?: ReactNode;
  right?: ReactNode;
  className?: string;
}

/** 统一页面顶部单行工具栏，确保全站控件基线对齐与 32px 等高，并透传顶栏拖拽区域 */
export function PageHeader({ left, right, className = "" }: PageHeaderProps) {
  return (
    <header className={`zf-view-header ${className}`.trim()} data-tauri-drag-region>
      <div className="zf-view-title-group" data-tauri-drag-region>
        {left}
      </div>
      {right && (
        <div className="zf-view-actions" data-tauri-drag-region>
          {right}
        </div>
      )}
    </header>
  );
}
