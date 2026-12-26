import type { ReactNode } from "react";

export interface SegmentedOption<T extends string> {
  value: T;
  label: ReactNode;
  icon?: ReactNode;
  count?: number;
}

export function SegmentedControl<T extends string>({
  value,
  options,
  onChange,
  fullWidth = false,
  size = "md",
  className = "",
}: {
  value: T;
  options: Array<SegmentedOption<T>>;
  onChange: (next: T) => void;
  fullWidth?: boolean;
  size?: "sm" | "md";
  className?: string;
}) {
  return (
    <div
      className={`zf-segmented zf-segmented-${size} ${
        fullWidth ? "zf-segmented-full" : ""
      } ${className}`.trim()}
      role="tablist"
    >
      {options.map((opt) => {
        const active = opt.value === value;
        return (
          <button
            key={opt.value}
            type="button"
            role="tab"
            aria-selected={active}
            className={`zf-segmented-item ${active ? "is-active" : ""}`.trim()}
            onClick={() => onChange(opt.value)}
          >
            {opt.icon}
            <span className="zf-segmented-label">{opt.label}</span>
            {typeof opt.count === "number" && (
              <span className="zf-segmented-count zf-tabular">{opt.count}</span>
            )}
          </button>
        );
      })}
    </div>
  );
}
