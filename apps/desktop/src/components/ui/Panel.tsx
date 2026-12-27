import type { HTMLAttributes, ReactNode } from "react";
import { Card } from "./Card";

export function Panel({
  className = "",
  children,
  ...rest
}: HTMLAttributes<HTMLElement>) {
  // Panel 复用统一卡片控件：保留 .zf-panel 类名以兼容既有布局选择器
  return (
    <Card
      as="section"
      variant="default"
      radius="xl"
      padding="none"
      className={`zf-panel ${className}`.trim()}
      {...rest}
    >
      {children}
    </Card>
  );
}

export function PanelHeader({
  title,
  icon,
  actions,
  className = "",
  children,
}: {
  title?: ReactNode;
  icon?: ReactNode;
  actions?: ReactNode;
  className?: string;
  children?: ReactNode;
}) {
  return (
    <div className={`zf-panel-header ${className}`.trim()}>
      {children ? (
        actions ? (
          <>
            <div className="zf-panel-header-main">{children}</div>
            <div className="zf-panel-header-actions">{actions}</div>
          </>
        ) : (
          children
        )
      ) : (
        <>
          <div className="zf-panel-title">
            {icon}
            <span className="zf-truncate">{title}</span>
          </div>
          {actions && <div className="zf-panel-header-actions">{actions}</div>}
        </>
      )}
    </div>
  );
}

export function PanelBody({
  className = "",
  children,
  ...rest
}: HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={`zf-panel-body ${className}`.trim()} {...rest}>
      {children}
    </div>
  );
}

export function PanelFooter({
  className = "",
  children,
  ...rest
}: HTMLAttributes<HTMLDivElement>) {
  return (
    <div className={`zf-panel-footer ${className}`.trim()} {...rest}>
      {children}
    </div>
  );
}
