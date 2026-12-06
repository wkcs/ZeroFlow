import { useState, type ReactNode } from "react";
import { ChevronDown, ChevronRight } from "lucide-react";

interface Props {
  title: string;
  icon?: ReactNode;
  badge?: ReactNode;
  action?: ReactNode;
  defaultOpen?: boolean;
  children: ReactNode;
}

export function StudioSection({
  title,
  icon,
  badge,
  action,
  defaultOpen = true,
  children,
}: Props) {
  const [open, setOpen] = useState(defaultOpen);

  return (
    <section className={`zf-studio-section ${open ? "is-open" : ""}`.trim()}>
      <div className="zf-studio-section-head">
        <button
          type="button"
          className="zf-studio-section-toggle"
          aria-expanded={open}
          onClick={() => setOpen((prev) => !prev)}
        >
          <span className="zf-studio-section-chevron">
            {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </span>
          {icon && <span className="zf-studio-section-icon">{icon}</span>}
          <span className="zf-studio-section-title">{title}</span>
          {badge}
        </button>
        {action && (
          <div className="zf-studio-section-action" onClick={(e) => e.stopPropagation()}>
            {action}
          </div>
        )}
      </div>
      {open && <div className="zf-studio-section-body">{children}</div>}
    </section>
  );
}
