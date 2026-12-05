import type { HTMLAttributes, ReactNode } from "react";

export function Panel({
  className = "",
  children,
  ...rest
}: HTMLAttributes<HTMLElement>) {
  return (
    <section className={`zf-panel ${className}`.trim()} {...rest}>
      {children}
    </section>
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
      {children ?? (
        <>
          <div className="zf-panel-title">
            {icon}
            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {title}
            </span>
          </div>
          {actions && <div style={{ display: "flex", alignItems: "center", gap: 6 }}>{actions}</div>}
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
