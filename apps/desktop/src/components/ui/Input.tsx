import type {
  InputHTMLAttributes,
  ReactNode,
  TextareaHTMLAttributes,
} from "react";

export { Select, type SelectChangeEvent, type SelectOption, type SelectOptionGroup, type SelectOptionOrGroup, type SelectProps } from "./Select";

export function Field({
  label,
  hint,
  hintPlacement = "inline",
  invalid = false,
  children,
}: {
  label: ReactNode;
  hint?: ReactNode;
  /** 说明文字位置：inline 与标签同行（默认），below 置于控件下方避免长说明挤压标签 */
  hintPlacement?: "inline" | "below";
  invalid?: boolean;
  children: ReactNode;
}) {
  const hintClass = `zf-field-hint${invalid ? " is-invalid" : ""}`;
  return (
    <div className={`zf-field${invalid ? " is-invalid" : ""}`}>
      <div className="zf-field-label">
        <span>{label}</span>
        {hint && hintPlacement === "inline" && (
          <span className={hintClass}>{hint}</span>
        )}
      </div>
      {children}
      {hint && hintPlacement === "below" && (
        <span className={`${hintClass} zf-field-hint-below`}>{hint}</span>
      )}
    </div>
  );
}

export interface InputProps extends InputHTMLAttributes<HTMLInputElement> {
  leftIcon?: ReactNode;
}

export function Input({ leftIcon, className = "", ...rest }: InputProps) {
  if (!leftIcon) {
    return <input className={`zf-input ${className}`.trim()} {...rest} />;
  }
  return (
    <div className="zf-input-wrap">
      <span className="zf-input-icon">{leftIcon}</span>
      <input className={`zf-input has-icon ${className}`.trim()} {...rest} />
    </div>
  );
}

export function Textarea({
  className = "",
  ...rest
}: TextareaHTMLAttributes<HTMLTextAreaElement>) {
  return <textarea className={`zf-textarea ${className}`.trim()} {...rest} />;
}
