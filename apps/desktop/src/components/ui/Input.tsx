import type {
  InputHTMLAttributes,
  ReactNode,
  SelectHTMLAttributes,
  TextareaHTMLAttributes,
} from "react";

export function Field({
  label,
  hint,
  children,
}: {
  label: ReactNode;
  hint?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="zf-field">
      <div className="zf-field-label">
        <span>{label}</span>
        {hint && <span className="zf-field-hint">{hint}</span>}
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

export function Select({
  className = "",
  children,
  ...rest
}: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <select className={`zf-select ${className}`.trim()} {...rest}>
      {children}
    </select>
  );
}
