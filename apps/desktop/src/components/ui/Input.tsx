import type {
  InputHTMLAttributes,
  ReactNode,
  TextareaHTMLAttributes,
} from "react";

export { Select, type SelectChangeEvent, type SelectOption, type SelectOptionGroup, type SelectOptionOrGroup, type SelectProps } from "./Select";

export function Field({
  label,
  hint,
  invalid = false,
  children,
}: {
  label: ReactNode;
  hint?: ReactNode;
  invalid?: boolean;
  children: ReactNode;
}) {
  return (
    <div className={`zf-field${invalid ? " is-invalid" : ""}`}>
      <div className="zf-field-label">
        <span>{label}</span>
        {hint && (
          <span className={`zf-field-hint${invalid ? " is-invalid" : ""}`}>{hint}</span>
        )}
      </div>
      {children}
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
