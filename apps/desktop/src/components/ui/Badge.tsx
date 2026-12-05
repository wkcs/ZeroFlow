import type { HTMLAttributes, ReactNode } from "react";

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
      {children}
    </span>
  );
}
