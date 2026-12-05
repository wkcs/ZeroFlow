import { useEffect, type ReactNode } from "react";
import { X } from "lucide-react";
import { Button } from "./Button";

export function Modal({
  open,
  onClose,
  title,
  subtitle,
  size = "md",
  footer,
  children,
}: {
  open: boolean;
  onClose: () => void;
  title: ReactNode;
  subtitle?: ReactNode;
  size?: "md" | "lg" | "xl";
  footer?: ReactNode;
  children: ReactNode;
}) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      className="zf-modal-backdrop"
      role="dialog"
      aria-modal="true"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className={`zf-modal ${
          size === "xl" ? "zf-modal-xl" : size === "lg" ? "zf-modal-lg" : ""
        }`.trim()}
      >
        <div className="zf-modal-header">
          <div>
            <h3 className="zf-modal-title">{title}</h3>
            {subtitle && <p className="zf-modal-subtitle">{subtitle}</p>}
          </div>
          <Button variant="ghost" size="icon" aria-label="关闭弹窗" onClick={onClose}>
            <X size={15} />
          </Button>
        </div>
        <div className="zf-modal-body">{children}</div>
        {footer && <div className="zf-modal-footer">{footer}</div>}
      </div>
    </div>
  );
}
