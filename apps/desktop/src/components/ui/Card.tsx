import type { HTMLAttributes, ReactNode } from "react";

export type CardVariant = "default" | "subtle" | "elevated" | "interactive";
export type CardPadding = "none" | "sm" | "md" | "lg";

export interface CardProps extends HTMLAttributes<HTMLDivElement> {
  variant?: CardVariant;
  selected?: boolean;
  padding?: CardPadding;
  children: ReactNode;
}

export function Card({
  variant = "default",
  selected = false,
  padding = "md",
  className = "",
  children,
  ...rest
}: CardProps) {
  const classes = [
    "zf-card",
    variant !== "default" ? `zf-card-${variant}` : "",
    `zf-card-pad-${padding}`,
    selected ? "is-selected" : "",
    className,
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={classes} {...rest}>
      {children}
    </div>
  );
}
