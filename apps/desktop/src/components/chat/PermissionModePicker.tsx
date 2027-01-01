import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, ListTodo, Shield } from "lucide-react";
import { useI18n } from "../../i18n";
import { formatShortcut } from "../../platform";
import type { InteractionMode, PermissionModeDescriptor } from "../../types";
import { isTopModal, registerModal } from "../ui/modalStack";

export interface PermissionModePickerProps {
  /** 当前运行时原生上报的权限模式列表（原样展示原厂 label，空数组时不渲染模式触发器） */
  permissionModes: PermissionModeDescriptor[];
  selectedModeId: string | null;
  defaultModeId?: string | null;
  /** 是否支持与权限模式正交的独立 Plan 模式开关 */
  supportsOrthogonalPlan: boolean;
  interactionMode: InteractionMode;
  disabled?: boolean;
  onSelectMode: (modeId: string) => void;
  onTogglePlanMode: (next: InteractionMode) => void;
}

interface MenuCoords {
  top?: number;
  bottom?: number;
  left: number;
  maxHeight: number;
}

/** 仅由 ZeroFlow 物理锁或 ACP 回调真实强制时展示极淡来源标签。 */
function shouldShowGuardTag(mode: PermissionModeDescriptor): boolean {
  return mode.enforcement === "hook-enforced" || mode.enforcement === "acp-callback";
}

/**
 * 沉静克制的 Composer 原生权限模式选择器与正交 Plan 开关：
 * - 100% 原样直出运行时原厂 `mode.label`，不重命名、不造假档位；
 * - 浮层经 `createPortal` 挂载至 `document.body` 并接入 `modalStack` 协调顶层 `Escape`；
 * - 仅当 `supportsOrthogonalPlan` 为真且模式列表中不存在 `is_plan` 项时渲染独立 `Plan` 开关。
 */
export function PermissionModePicker({
  permissionModes,
  selectedModeId,
  defaultModeId = null,
  supportsOrthogonalPlan,
  interactionMode,
  disabled = false,
  onSelectMode,
  onTogglePlanMode,
}: PermissionModePickerProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<MenuCoords | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const modalIdRef = useRef<symbol>(Symbol("permission-mode-picker"));

  const hasModes = permissionModes.length > 0;
  const showOrthogonalPlan = useMemo(
    () => supportsOrthogonalPlan && permissionModes.every((m) => !m.is_plan),
    [supportsOrthogonalPlan, permissionModes]
  );

  const selectedMode = useMemo(() => {
    if (!hasModes) return null;
    return (
      permissionModes.find((m) => m.id === selectedModeId) ??
      (defaultModeId ? permissionModes.find((m) => m.id === defaultModeId) : undefined) ??
      permissionModes[0] ??
      null
    );
  }, [hasModes, permissionModes, selectedModeId, defaultModeId]);

  const computeCoords = useCallback((): MenuCoords | null => {
    const triggerEl = triggerRef.current;
    if (!triggerEl) return null;
    const rect = triggerEl.getBoundingClientRect();
    if (
      rect.bottom < 0 ||
      rect.top > window.innerHeight ||
      rect.right < 0 ||
      rect.left > window.innerWidth
    ) {
      return null;
    }
    const margin = 8;
    const sideOffset = 6;
    const estimatedWidth = Math.max(menuRef.current?.offsetWidth ?? 208, 184);
    const spaceAbove = Math.max(0, rect.top - margin - sideOffset);
    const spaceBelow = Math.max(0, window.innerHeight - rect.bottom - margin - sideOffset);
    const openUp = spaceAbove >= 160 || spaceAbove >= spaceBelow;
    const left = Math.max(
      margin,
      Math.min(Math.round(rect.left), window.innerWidth - estimatedWidth - margin)
    );
    const available = openUp ? spaceAbove : spaceBelow;
    const maxHeight = Math.max(120, Math.min(280, Math.round(available)));
    if (openUp) {
      return {
        bottom: Math.round(window.innerHeight - rect.top + sideOffset),
        left,
        maxHeight,
      };
    }
    return {
      top: Math.round(rect.bottom + sideOffset),
      left,
      maxHeight,
    };
  }, []);

  useLayoutEffect(() => {
    if (!open) {
      setCoords(null);
      return;
    }
    const unregister = registerModal(modalIdRef.current);
    const initial = computeCoords();
    if (!initial) {
      setOpen(false);
    } else {
      setCoords(initial);
    }
    return unregister;
  }, [open, computeCoords]);

  const hasCoords = Boolean(coords);
  useLayoutEffect(() => {
    if (!open || !hasCoords) return;
    const next = computeCoords();
    if (next) {
      setCoords((prev) =>
        prev &&
        prev.top === next.top &&
        prev.bottom === next.bottom &&
        prev.left === next.left &&
        prev.maxHeight === next.maxHeight
          ? prev
          : next
      );
    }
  }, [open, hasCoords, permissionModes.length, computeCoords]);

  useEffect(() => {
    if (!open) return;

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (!isTopModal(modalIdRef.current)) return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };

    const onBlur = () => setOpen(false);
    const onScroll = (e: Event) => {
      const target = e.target as Node | null;
      if (target && menuRef.current?.contains(target)) return;
      const next = computeCoords();
      if (!next) {
        setOpen(false);
        return;
      }
      setCoords(next);
    };
    const onResize = () => {
      const next = computeCoords();
      if (!next) {
        setOpen(false);
        return;
      }
      setCoords(next);
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("blur", onBlur);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
    };
  }, [open, computeCoords]);

  if (!hasModes && !showOrthogonalPlan) {
    return null;
  }

  const menuStyle: CSSProperties | undefined = coords
    ? {
        top: coords.top,
        bottom: coords.bottom,
        left: coords.left,
        maxHeight: coords.maxHeight,
      }
    : undefined;

  const isPlanActive = interactionMode === "plan";
  const cycleHint =
    permissionModes.length > 1
      ? t("runtime.permissionCycleHint", {
          shortcut: formatShortcut("cyclePermissionMode"),
        })
      : t("runtime.permissionLabel");

  return (
    <div className="zf-perm-picker-group">
      {hasModes && selectedMode && (
        <>
          <button
            ref={triggerRef}
            type="button"
            disabled={disabled}
            className={`zf-perm-trigger ${open ? "is-active" : ""} ${
              selectedMode.rank >= 4 ? "is-elevated" : ""
            }`.trim()}
            title={cycleHint}
            aria-label={t("runtime.permissionLabel")}
            aria-haspopup="menu"
            aria-expanded={open}
            onClick={() => setOpen((prev) => !prev)}
          >
            <Shield size={13} strokeWidth={1.5} aria-hidden="true" />
            <span className="zf-perm-trigger-label">{selectedMode.label}</span>
            <ChevronDown size={11} strokeWidth={1.5} className="zf-perm-trigger-caret" aria-hidden="true" />
          </button>

          {open &&
            coords &&
            createPortal(
              <div
                ref={menuRef}
                role="menu"
                aria-label={t("runtime.permissionLabel")}
                className="zf-perm-menu-portal"
                style={menuStyle}
              >
                {permissionModes.map((mode) => {
                  const active = mode.id === selectedMode.id;
                  const guarded = shouldShowGuardTag(mode);
                  return (
                    <button
                      key={mode.id}
                      type="button"
                      role="menuitemradio"
                      aria-checked={active}
                      className={`zf-perm-menu-item ${active ? "is-selected" : ""}`.trim()}
                      onClick={() => {
                        setOpen(false);
                        if (mode.id !== selectedMode.id) {
                          onSelectMode(mode.id);
                        }
                        triggerRef.current?.focus();
                      }}
                    >
                      <span className="zf-perm-menu-item-left">
                        <span className="zf-perm-menu-item-label">{mode.label}</span>
                      </span>
                      <span className="zf-perm-menu-item-right">
                        {guarded && (
                          <span className="zf-perm-guard-tag">
                            {t("runtime.permissionGuardTag")}
                          </span>
                        )}
                        {active && (
                          <Check
                            size={13}
                            strokeWidth={1.5}
                            className="zf-perm-check-icon"
                            aria-hidden="true"
                          />
                        )}
                      </span>
                    </button>
                  );
                })}
              </div>,
              document.body
            )}
        </>
      )}

      {showOrthogonalPlan && (
        <button
          type="button"
          disabled={disabled}
          aria-pressed={isPlanActive}
          aria-label={t("runtime.planModeLabel")}
          className={`zf-perm-plan-chip ${isPlanActive ? "is-active" : ""}`.trim()}
          onClick={() => onTogglePlanMode(isPlanActive ? "default" : "plan")}
        >
          <ListTodo size={12} strokeWidth={1.5} aria-hidden="true" />
          <span>Plan</span>
        </button>
      )}
    </div>
  );
}
