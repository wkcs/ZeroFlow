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
  mono?: boolean;
  children: ReactNode;
}

export function Badge({
  variant = "neutral",
  dot = false,
  pulse = false,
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
      {dot && <span className={`zf-dot ${pulse ? "zf-dot-pulse" : ""}`} />}
      {children}
    </span>
  );
}
