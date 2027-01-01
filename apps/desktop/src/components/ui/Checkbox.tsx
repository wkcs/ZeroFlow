import type { ReactNode } from "react";
import { Check } from "lucide-react";

export interface CheckboxProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label?: ReactNode;
  description?: ReactNode;
  disabled?: boolean;
  className?: string;
  ariaLabel?: string;
  id?: string;
}

/** 主题化复选框控件，替代与暗色主题割裂的原生 checkbox */
export function Checkbox({
  checked,
  onChange,
  label,
  description,
  disabled = false,
  className = "",
  ariaLabel,
  id,
}: CheckboxProps) {
  return (
    <label
      className={`zf-checkbox ${checked ? "is-checked" : ""} ${
        disabled ? "is-disabled" : ""
      } ${className}`.trim()}
    >
      <input
        id={id}
        type="checkbox"
        className="zf-checkbox-input"
        checked={checked}
        disabled={disabled}
        aria-label={ariaLabel ?? (typeof label === "string" ? label : undefined)}
        onChange={(e) => {
          if (!disabled) onChange(e.target.checked);
        }}
      />
      <span className="zf-checkbox-box" aria-hidden="true">
        {checked && <Check size={11} strokeWidth={1.5} />}
      </span>
      {(label || description) && (
        <span className="zf-checkbox-text">
          {label && <span className="zf-checkbox-label">{label}</span>}
          {description && <span className="zf-checkbox-desc">{description}</span>}
        </span>
      )}
    </label>
  );
}
