import {
  Children,
  Fragment,
  cloneElement,
  isValidElement,
  type HTMLAttributes,
  type ReactNode,
} from "react";

export type BadgeVariant =
  | "neutral"
  | "accent"
  | "ok"
  | "warn"
  | "err"
  | "info"
  | "dynamic";

export interface BadgeProps extends HTMLAttributes<HTMLSpanElement> {
  variant?: BadgeVariant;
  dot?: boolean;
  pulse?: boolean;
  spin?: boolean;
  mono?: boolean;
  children: ReactNode;
}

/** 将连续文本合并为一个可截断的标签容器，图标等元素保持独立伸缩项 */
function renderBadgeContent(children: ReactNode): ReactNode[] {
  const nodes: ReactNode[] = [];
  let textBuffer = "";
  let keyIndex = 0;

  const flushText = () => {
    if (!textBuffer) return;
    nodes.push(
      <span key={`text-${keyIndex++}`} className="zf-badge-label">
        {textBuffer}
      </span>
    );
    textBuffer = "";
  };

  Children.forEach(children, (child) => {
    if (child === null || child === undefined || typeof child === "boolean") return;
    if (typeof child === "string" || typeof child === "number") {
      textBuffer += String(child);
      return;
    }
    flushText();
    if (isValidElement(child)) {
      nodes.push(child.key != null ? child : cloneElement(child, { key: `node-${keyIndex++}` }));
    } else {
      nodes.push(<Fragment key={`node-${keyIndex++}`}>{child}</Fragment>);
    }
  });
  flushText();
  return nodes;
}

export function Badge({
  variant = "neutral",
  dot = false,
  pulse = false,
  spin = false,
  mono = false,
  className = "",
  children,
  ...rest
}: BadgeProps) {
  const classes = [
    "zf-badge",
    `zf-badge-${variant}`,
    mono ? "zf-badge-mono" : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <span className={classes} {...rest}>
      {spin ? (
        <span className="zf-spinner zf-spinner-sm" aria-hidden="true" />
      ) : (
        dot && <span className={`zf-dot ${pulse ? "zf-dot-pulse" : ""}`} />
      )}
      {renderBadgeContent(children)}
    </span>
  );
}
