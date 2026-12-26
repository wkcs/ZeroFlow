import type { ReactNode } from "react";

export interface PageHeaderProps {
  left?: ReactNode;
  right?: ReactNode;
  className?: string;
}

/** 统一页面顶部单行工具栏，确保全站控件基线对齐与 32px 等高 */
export function PageHeader({ left, right, className = "" }: PageHeaderProps) {
  return (
    <header className={`zf-view-header ${className}`.trim()}>
      <div className="zf-view-title-group">{left}</div>
      {right && <div className="zf-view-actions">{right}</div>}
    </header>
  );
}
