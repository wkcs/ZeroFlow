import { useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";

interface Props {
  title: string;
  icon?: ReactNode;
  badge?: ReactNode;
  action?: ReactNode;
  defaultOpen?: boolean;
  collapsible?: boolean;
  children: ReactNode;
}

/** 单层平铺发丝线分区：不再包裹圆角边框盒，靠顶部发丝线与留白建立层次 */
export function StudioSection({
  title,
  icon,
  badge,
  action,
  defaultOpen = true,
  collapsible = true,
  children,
}: Props) {
  const [open, setOpen] = useState(defaultOpen);
  const expanded = collapsible ? open : true;

  return (
    <section className={`zf-studio-section ${expanded ? "is-open" : ""}`.trim()}>
      <div className="zf-studio-section-head">
        {collapsible ? (
          <button
            type="button"
            className="zf-studio-section-toggle"
            aria-expanded={expanded}
            onClick={() => setOpen((prev) => !prev)}
          >
            <span className="zf-studio-section-chevron">
              {expanded ? (
                <ChevronDown size={14} strokeWidth={1.6} />
              ) : (
                <ChevronRight size={14} strokeWidth={1.6} />
              )}
            </span>
            {icon && <span className="zf-studio-section-icon">{icon}</span>}
            <span className="zf-studio-section-title">{title}</span>
            {badge}
          </button>
        ) : (
          <div className="zf-studio-section-static">
            {icon && <span className="zf-studio-section-icon">{icon}</span>}
            <span className="zf-studio-section-title">{title}</span>
            {badge}
          </div>
        )}
        {action && (
          <div className="zf-studio-section-action" onClick={(e) => e.stopPropagation()}>
            {action}
          </div>
        )}
      </div>
      {expanded && <div className="zf-studio-section-body">{children}</div>}
    </section>
  );
}
