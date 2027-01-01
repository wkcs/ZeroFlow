import { useEffect, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { Button } from "./Button";
import { isTopModal, registerModal } from "./modalStack";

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
  // 保持稳定的弹窗身份标识，配合全局弹窗栈保证嵌套弹窗按后进先出响应 Esc
  const modalIdRef = useRef<symbol | null>(null);
  if (modalIdRef.current === null) {
    modalIdRef.current = Symbol("zf-modal");
  }

  useEffect(() => {
    if (!open) return;
    const modalId = modalIdRef.current!;
    const unregister = registerModal(modalId);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopModal(modalId)) {
        e.stopPropagation();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      unregister();
    };
  }, [open, onClose]);

  if (!open) return null;

  const content = (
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
          <Button
            variant="ghost"
            size="icon"
            title="关闭弹窗"
            aria-label="关闭弹窗"
            onClick={onClose}
          >
            <X size={15} strokeWidth={1.5} />
          </Button>
        </div>
        <div className="zf-modal-body">{children}</div>
        {footer && <div className="zf-modal-footer">{footer}</div>}
      </div>
    </div>
  );

  if (typeof document === "undefined") {
    return content;
  }
  return createPortal(content, document.body);
}
