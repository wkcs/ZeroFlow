import type { HTMLAttributes, KeyboardEvent, MouseEvent as ReactMouseEvent, ReactNode } from "react";
import {
  Card,
  type CardPadding,
  type CardRadius,
  type CardTone,
  type CardVariant,
} from "./Card";

export interface ListItemProps extends Omit<HTMLAttributes<HTMLDivElement>, "title"> {
  /** 卡片视觉变体；缺省时有 bordered 用 subtle，否则用 ghost */
  variant?: CardVariant;
  /** 语义色调，映射主题态 */
  tone?: CardTone;
  /** 内边距档位 */
  padding?: CardPadding;
  /** 圆角档位 */
  radius?: CardRadius;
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

/** 统一主从分栏列表项：基于 Card 控件，自带防溢出与主题换色 */
export function ListItem({
  variant,
  tone = "neutral",
  padding = "xs",
  radius = "md",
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
  const resolvedVariant: CardVariant = variant ?? (bordered ? "subtle" : "ghost");

  return (
    <Card
      as="div"
      variant={resolvedVariant}
      tone={tone}
      padding={padding}
      radius={radius}
      selected={selected}
      interactive={interactive}
      disabled={disabled}
      role={interactive ? "button" : undefined}
      tabIndex={interactive ? 0 : undefined}
      aria-current={selected ? "true" : undefined}
      className={`zf-list-item ${bordered ? "is-bordered" : ""} ${muted ? "is-muted" : ""} ${className}`
        .replace(/\s+/g, " ")
        .trim()}
      onClick={(e) => {
        if (disabled) return;
        onClick?.(e as unknown as ReactMouseEvent<HTMLDivElement>);
      }}
      onKeyDown={(e) => {
        if (disabled) return;
        onKeyDown?.(e as unknown as KeyboardEvent<HTMLDivElement>);
        // 仅当焦点在卡片自身时才把 Enter/Space 转为选中，避免拦截嵌套控件（开关、按钮）的键盘激活
        if (
          interactive &&
          (e.key === "Enter" || e.key === " ") &&
          e.target === e.currentTarget
        ) {
          e.preventDefault();
          e.currentTarget.click();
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
    </Card>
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
