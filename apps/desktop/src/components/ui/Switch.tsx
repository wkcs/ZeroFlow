import type { ReactNode } from "react";

interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  ariaLabel?: string;
}

/** 轻量开关控件，替代冗长的复选框文字行 */
export function Switch({
  checked,
  onChange,
  disabled = false,
  ariaLabel,
}: SwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      disabled={disabled}
      className={`zf-switch ${checked ? "is-checked" : ""}`.trim()}
      onClick={() => {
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
}

/** 左文右开关的单行配置项 */
export function SwitchRow({
  label,
  description,
  checked,
  onChange,
  disabled = false,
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
        ariaLabel={typeof label === "string" ? label : undefined}
      />
    </div>
  );
}
