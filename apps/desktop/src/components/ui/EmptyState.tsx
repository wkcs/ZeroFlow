import type { ReactNode } from "react";

export function EmptyState({
  icon,
  title,
  description,
  action,
}: {
  icon?: ReactNode;
  title: ReactNode;
  description?: ReactNode;
  action?: ReactNode;
}) {
  return (
    <div className="zf-empty">
      {icon && <div className="zf-empty-icon">{icon}</div>}
      <div className="zf-empty-title">{title}</div>
      {description && <div className="zf-empty-desc">{description}</div>}
      {action && <div style={{ marginTop: 6 }}>{action}</div>}
    </div>
  );
}
