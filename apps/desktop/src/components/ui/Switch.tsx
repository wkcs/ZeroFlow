import type { ReactNode } from "react";

export interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  ariaLabel?: string;
  title?: string;
  tone?: "accent" | "ok";
}

/** 统一开关控件，支持强调色与成功色两种语义 */
export function Switch({
  checked,
  onChange,
  disabled = false,
  ariaLabel,
  title,
  tone = "accent",
}: SwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      title={title}
      disabled={disabled}
      className={`zf-switch ${tone === "ok" ? "is-tone-ok" : ""} ${
        checked ? "is-checked" : ""
      }`.trim()}
      onClick={(e) => {
        e.stopPropagation();
        if (!disabled) onChange(!checked);
      }}
    >
      <span className="zf-switch-thumb" />
    </button>
  );
}

interface SwitchRowProps {
  label: ReactNode;
  description?: ReactNode;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  tone?: "accent" | "ok";
}

/** 左文右开关的单行配置项 */
export function SwitchRow({
  label,
  description,
  checked,
  onChange,
  disabled = false,
  tone = "accent",
}: SwitchRowProps) {
  return (
    <div className={`zf-switch-row ${disabled ? "is-disabled" : ""}`.trim()}>
      <div className="zf-switch-row-text">
        <span className="zf-switch-row-label">{label}</span>
        {description && <span className="zf-switch-row-desc">{description}</span>}
      </div>
      <Switch
        checked={checked}
        onChange={onChange}
        disabled={disabled}
        tone={tone}
        ariaLabel={typeof label === "string" ? label : undefined}
      />
    </div>
  );
}
