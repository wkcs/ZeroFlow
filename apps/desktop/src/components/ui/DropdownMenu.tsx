import { useEffect, useRef, useState, type ReactNode } from "react";
import { Popover } from "./Popover";

export interface DropdownMenuItem {
  id: string;
  label: ReactNode;
  icon?: ReactNode;
  meta?: ReactNode;
  danger?: boolean;
  disabled?: boolean;
  dividerBefore?: boolean;
  onSelect: () => void;
}

export interface DropdownMenuProps {
  /** 触发按钮渲染函数或节点，会自动绑定 ref 与展开事件 */
  trigger: (props: {
    ref: React.RefObject<HTMLButtonElement | null>;
    open: boolean;
    toggle: () => void;
    ariaProps: {
      "aria-haspopup": "menu";
      "aria-expanded": boolean;
    };
  }) => ReactNode;
  items: DropdownMenuItem[];
  align?: "start" | "end";
  placement?: "bottom" | "top";
  minWidth?: number;
  maxWidth?: number;
  maxHeight?: number;
  className?: string;
  ariaLabel?: string;
  /** 受控开关（可选） */
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}

/**
 * 统一操作菜单组件：
 * 基于 Portal Popover 渲染，避免被容器裁剪，支持键盘导航与点击外部自动收回
 */
export function DropdownMenu({
  trigger,
  items,
  align = "end",
  placement = "bottom",
  minWidth = 180,
  maxWidth = 348,
  maxHeight = 280,
  className = "",
  ariaLabel,
  open: controlledOpen,
  onOpenChange,
}: DropdownMenuProps) {
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false);

  const isControlled = controlledOpen !== undefined;
  const open = isControlled ? controlledOpen : uncontrolledOpen;
  const setOpen = (next: boolean) => {
    if (!isControlled) setUncontrolledOpen(next);
    onOpenChange?.(next);
  };

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      const container = contentRef.current;
      if (!container) return;
      const focusable = Array.from(
        container.querySelectorAll<HTMLButtonElement>("[role='menuitem']:not(:disabled)")
      );
      if (focusable.length === 0) return;
      const currentIdx = focusable.indexOf(document.activeElement as HTMLButtonElement);
      if (e.key === "ArrowDown") {
        e.preventDefault();
        focusable[(currentIdx + 1) % focusable.length]?.focus();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        focusable[(currentIdx - 1 + focusable.length) % focusable.length]?.focus();
      } else if (e.key === "Home") {
        e.preventDefault();
        focusable[0]?.focus();
      } else if (e.key === "End") {
        e.preventDefault();
        focusable[focusable.length - 1]?.focus();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open]);

  return (
    <>
      {trigger({
        ref: triggerRef,
        open,
        toggle: () => setOpen(!open),
        ariaProps: {
          "aria-haspopup": "menu",
          "aria-expanded": open,
        },
      })}
      <Popover
        open={open}
        onOpenChange={setOpen}
        triggerRef={triggerRef}
        contentRef={contentRef}
        align={align}
        placement={placement}
        minWidth={minWidth}
        maxWidth={maxWidth}
        maxHeight={maxHeight}
        sideOffset={4}
        role="menu"
        ariaLabel={ariaLabel}
        className={`zf-dropdown-panel ${className}`.trim()}
      >
        <div className="zf-dropdown-list">
          {items.map((item) => (
            <div key={item.id}>
              {item.dividerBefore && <div className="zf-dropdown-divider" role="separator" />}
              <button
                type="button"
                role="menuitem"
                disabled={item.disabled}
                className={`zf-dropdown-menu-item ${item.danger ? "is-danger" : ""}`.trim()}
                onClick={() => {
                  if (item.disabled) return;
                  setOpen(false);
                  item.onSelect();
                }}
              >
                <span className="zf-dropdown-menu-item-main">
                  {item.icon && <span className="zf-dropdown-menu-item-icon">{item.icon}</span>}
                  <span className="zf-dropdown-menu-item-label">{item.label}</span>
                </span>
                {item.meta && <span className="zf-dropdown-menu-item-meta">{item.meta}</span>}
              </button>
            </div>
          ))}
        </div>
      </Popover>
    </>
  );
}
