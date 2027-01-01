import { useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";

export interface SectionProps {
  title: ReactNode;
  icon?: ReactNode;
  badge?: ReactNode;
  action?: ReactNode;
  defaultOpen?: boolean;
  collapsible?: boolean;
  className?: string;
  children: ReactNode;
}

/** 单层平铺发丝线分组容器：不额外包裹厚边框盒，靠顶部发丝线与留白建立层次 */
export function Section({
  title,
  icon,
  badge,
  action,
  defaultOpen = true,
  collapsible = true,
  className = "",
  children,
}: SectionProps) {
  const [open, setOpen] = useState(defaultOpen);
  const expanded = collapsible ? open : true;

  return (
    <section className={`zf-section ${expanded ? "is-open" : ""} ${className}`.trim()}>
      <div className="zf-section-head">
        {collapsible ? (
          <button
            type="button"
            className="zf-section-toggle"
            aria-expanded={expanded}
            onClick={() => setOpen((prev) => !prev)}
          >
            <span className="zf-section-chevron">
              {expanded ? (
                <ChevronDown size={14} strokeWidth={1.5} />
              ) : (
                <ChevronRight size={14} strokeWidth={1.5} />
              )}
            </span>
            {icon && <span className="zf-section-icon">{icon}</span>}
            <span className="zf-section-title">{title}</span>
            {badge}
          </button>
        ) : (
          <div className="zf-section-static">
            {icon && <span className="zf-section-icon">{icon}</span>}
            <span className="zf-section-title">{title}</span>
            {badge}
          </div>
        )}
        {action && (
          <div className="zf-section-action" onClick={(e) => e.stopPropagation()}>
            {action}
          </div>
        )}
      </div>
      {expanded && <div className="zf-section-body">{children}</div>}
    </section>
  );
}
