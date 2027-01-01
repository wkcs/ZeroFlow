import {
  createElement,
  type ElementType,
  type HTMLAttributes,
  type MouseEventHandler,
  type ReactNode,
} from "react";

export type CardVariant =
  | "default"
  | "well"
  | "tile"
  | "subtle"
  | "elevated"
  | "inset"
  | "interactive"
  | "floating"
  | "dashed"
  | "outline"
  | "ghost";
export type CardTone = "neutral" | "accent" | "ok" | "warn" | "err" | "info" | "dynamic";
export type CardPadding = "none" | "xs" | "sm" | "md" | "lg";
export type CardRadius = "sm" | "md" | "lg" | "xl" | "pill";
export type CardElement = "div" | "section" | "article" | "aside" | "li" | "button" | "a";
export type CardOverflow = "hidden" | "visible";
export type CardClamp = 0 | 1 | 2 | 3 | 4;

export interface CardProps
  extends Omit<HTMLAttributes<HTMLElement>, "onClick" | "children"> {
  /** 渲染标签，默认 div；可用 button / section / li 等语义元素 */
  as?: CardElement;
  /** 视觉变体，决定表面色阶、边框与阴影 */
  variant?: CardVariant;
  /** 语义色调，映射主题的 --zf-*-soft / -border 令牌 */
  tone?: CardTone;
  /** 内边距档位 */
  padding?: CardPadding;
  /** 圆角档位（对应 --zf-radius-*） */
  radius?: CardRadius;
  /** 选中态：强调描边 + 抬高表面 + 1px 环线 */
  selected?: boolean;
  /** 追加可交互态（hover / focus-visible / 指针），可与任意变体组合 */
  interactive?: boolean;
  /** 溢出策略，默认 hidden 防止子内容撑破卡片 */
  overflow?: CardOverflow;
  /** as="button" 时生效 */
  disabled?: boolean;
  /** as="button" 时生效，默认 button */
  type?: "button" | "submit" | "reset";
  /** as="a" 时生效 */
  href?: string;
  onClick?: MouseEventHandler<HTMLElement>;
  children?: ReactNode;
}

export function Card({
  as = "div",
  variant = "default",
  tone = "neutral",
  padding = "md",
  radius = "lg",
  selected = false,
  interactive = false,
  overflow = variant === "floating" ? "visible" : "hidden",
  disabled = false,
  type = "button",
  className = "",
  children,
  onClick,
  href,
  ...rest
}: CardProps) {
  const isInteractive = variant === "interactive" || interactive;

  const classes = [
    "zf-card",
    variant !== "default" ? `zf-card-${variant}` : "",
    tone !== "neutral" ? `zf-card-tone-${tone}` : "",
    `zf-card-pad-${padding}`,
    radius !== "lg" ? `zf-card-radius-${radius}` : "",
    overflow === "visible" ? "zf-card-overflow-visible" : "",
    isInteractive ? "zf-card-interactive" : "",
    selected ? "is-selected" : "",
    disabled ? "is-disabled" : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  const extraProps: Record<string, unknown> = {};
  if (as === "button") {
    extraProps.type = type;
    extraProps.disabled = disabled;
    if (onClick) extraProps.onClick = onClick;
  } else {
    if (as === "a" && href !== undefined) extraProps.href = href;
    if (onClick) extraProps.onClick = onClick;
    if (disabled) extraProps["aria-disabled"] = true;
  }

  return createElement(
    as as ElementType,
    { className: classes, ...extraProps, ...rest },
    children
  );
}

export interface CardHeaderProps extends Omit<HTMLAttributes<HTMLDivElement>, "title"> {
  icon?: ReactNode;
  title?: ReactNode;
  subtitle?: ReactNode;
  actions?: ReactNode;
  /** 空间不足时允许操作区换行 */
  wrap?: boolean;
  children?: ReactNode;
}

/** 卡片头部：左侧图标 + 单行省略标题 + 副标题，右侧操作区自动收缩不撑破 */
export function CardHeader({
  icon,
  title,
  subtitle,
  actions,
  wrap = false,
  className = "",
  children,
  ...rest
}: CardHeaderProps) {
  const hasStructured = icon !== undefined || title !== undefined || subtitle !== undefined;
  return (
    <div
      className={`zf-card-header ${wrap ? "is-wrap" : ""} ${className}`.replace(/\s+/g, " ").trim()}
      {...rest}
    >
      {children !== undefined ? (
        <>
          <div className="zf-card-header-main">{children}</div>
          {actions !== undefined && <div className="zf-card-actions">{actions}</div>}
        </>
      ) : hasStructured ? (
        <>
          <div className="zf-card-header-main">
            {icon !== undefined && <span className="zf-card-icon">{icon}</span>}
            <div className="zf-card-heading">
              {title !== undefined && (
                <span className="zf-card-title zf-card-clamp-1" title={typeof title === "string" ? title : undefined}>
                  {title}
                </span>
              )}
              {subtitle !== undefined && (
                <span className="zf-card-subtitle" title={typeof subtitle === "string" ? subtitle : undefined}>
                  {subtitle}
                </span>
              )}
            </div>
          </div>
          {actions !== undefined && <div className="zf-card-actions">{actions}</div>}
        </>
      ) : (
        <div className="zf-card-actions">{actions}</div>
      )}
    </div>
  );
}

export interface CardTitleProps extends HTMLAttributes<HTMLElement> {
  as?: "div" | "h3" | "h4" | "span";
  /** 1~4 行截断，0 表示自动换行不截断 */
  clamp?: CardClamp;
}

export function CardTitle({
  as = "div",
  clamp = 1,
  className = "",
  children,
  ...rest
}: CardTitleProps) {
  const clampClass = clamp === 0 ? "zf-card-wrap" : `zf-card-clamp-${clamp}`;
  return createElement(
    as as ElementType,
    { className: `zf-card-title ${clampClass} ${className}`.replace(/\s+/g, " ").trim(), ...rest },
    children
  );
}

export interface CardDescriptionProps extends HTMLAttributes<HTMLDivElement> {
  /** 1~4 行截断，0 表示自动换行不截断 */
  clamp?: CardClamp;
}

/** 卡片描述：默认自动换行并允许长词断行，可选行数截断 */
export function CardDescription({
  clamp = 0,
  className = "",
  children,
  ...rest
}: CardDescriptionProps) {
  const clampClass = clamp === 0 ? "zf-card-wrap" : `zf-card-clamp-${clamp}`;
  return (
    <div
      className={`zf-card-desc ${clampClass} ${className}`.replace(/\s+/g, " ").trim()}
      {...rest}
    >
      {children}
    </div>
  );
}

export interface CardBodyProps extends HTMLAttributes<HTMLDivElement> {
  children?: ReactNode;
}

export function CardBody({ className = "", children, ...rest }: CardBodyProps) {
  return (
    <div className={`zf-card-body ${className}`.trim()} {...rest}>
      {children}
    </div>
  );
}

export interface CardFooterProps extends HTMLAttributes<HTMLDivElement> {
  children?: ReactNode;
}

export function CardFooter({ className = "", children, ...rest }: CardFooterProps) {
  return (
    <div className={`zf-card-footer ${className}`.trim()} {...rest}>
      {children}
    </div>
  );
}
