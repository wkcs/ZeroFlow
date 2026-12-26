import type { ButtonHTMLAttributes, ReactNode } from "react";

export interface ChipProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  active?: boolean;
  icon?: ReactNode;
  children: ReactNode;
}

/** 统一可选/快捷标签按钮，替代各页重复的模板芯片与快捷接入按钮 */
export function Chip({
  active = false,
  icon,
  className = "",
  type = "button",
  children,
  ...rest
}: ChipProps) {
  return (
    <button
      type={type}
      className={`zf-chip ${active ? "is-active" : ""} ${className}`.trim()}
      {...rest}
    >
      {icon && <span className="zf-chip-icon">{icon}</span>}
      <span>{children}</span>
    </button>
  );
}

/** 标签条容器，可带左侧标题 */
export function ChipGroup({
  label,
  ariaLabel,
  className = "",
  children,
}: {
  label?: ReactNode;
  ariaLabel?: string;
  className?: string;
  children: ReactNode;
}) {
  return (
    <div className={`zf-chip-group ${className}`.trim()} aria-label={ariaLabel}>
      {label && <span className="zf-chip-group-label">{label}</span>}
      <div className="zf-chip-group-list">{children}</div>
    </div>
  );
}
