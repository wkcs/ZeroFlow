import type { HTMLAttributes, ReactNode } from "react";

export interface ListItemProps extends Omit<HTMLAttributes<HTMLDivElement>, "title"> {
  selected?: boolean;
  muted?: boolean;
  bordered?: boolean;
  leading?: ReactNode;
  title: ReactNode;
  subtitle?: ReactNode;
  meta?: ReactNode;
  trailing?: ReactNode;
  tags?: ReactNode;
  disabled?: boolean;
}

/** 统一主从分栏列表项，保证各页面左侧列表的圆角、密度与选中态完全一致 */
export function ListItem({
  selected = false,
  muted = false,
  bordered = false,
  leading,
  title,
  subtitle,
  meta,
  trailing,
  tags,
  disabled = false,
  className = "",
  onClick,
  onKeyDown,
  ...rest
}: ListItemProps) {
  const interactive = Boolean(onClick) && !disabled;

  return (
    <div
      role={interactive ? "button" : undefined}
      tabIndex={interactive ? 0 : undefined}
      aria-disabled={disabled || undefined}
      aria-current={selected ? "true" : undefined}
      className={`zf-list-item ${bordered ? "is-bordered" : ""} ${selected ? "is-selected" : ""} ${
        muted ? "is-muted" : ""
      } ${interactive ? "is-interactive" : ""} ${disabled ? "is-disabled" : ""} ${className}`.trim()}
      onClick={(e) => {
        if (disabled) return;
        onClick?.(e);
      }}
      onKeyDown={(e) => {
        if (disabled) return;
        onKeyDown?.(e);
        if (interactive && (e.key === "Enter" || e.key === " ")) {
          e.preventDefault();
          (e.currentTarget as HTMLDivElement).click();
        }
      }}
      {...rest}
    >
      <div className="zf-list-item-row">
        <div className="zf-list-item-main">
          <div className="zf-list-item-top">
            {leading && <span className="zf-list-item-leading">{leading}</span>}
            <span className="zf-list-item-title">{title}</span>
          </div>
          {(subtitle || meta) && (
            <div className="zf-list-item-bottom">
              {subtitle && <span className="zf-list-item-subtitle">{subtitle}</span>}
              {meta && <span className="zf-list-item-meta">{meta}</span>}
            </div>
          )}
        </div>
        {trailing && (
          <div className="zf-list-item-trailing" onClick={(e) => e.stopPropagation()}>
            {trailing}
          </div>
        )}
      </div>
      {tags && <div className="zf-list-item-tags">{tags}</div>}
    </div>
  );
}

/** 列表分组容器 */
export function ListGroup({
  title,
  count,
  children,
  className = "",
}: {
  title: ReactNode;
  count?: number;
  children: ReactNode;
  className?: string;
}) {
  return (
    <div className={`zf-list-group ${className}`.trim()}>
      <div className="zf-list-group-head">
        <span>{title}</span>
        {typeof count === "number" && (
          <span className="zf-list-group-count zf-tabular">{count}</span>
        )}
      </div>
      <div className="zf-list-group-body">{children}</div>
    </div>
  );
}
