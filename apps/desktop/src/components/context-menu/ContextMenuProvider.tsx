import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";
import {
  CheckSquare,
  ClipboardPaste,
  Code2,
  Command,
  Copy,
  ExternalLink,
  Link2,
  PanelLeft,
  Quote,
  Redo2,
  RefreshCw,
  Scissors,
  Settings,
  SunMoon,
  Undo2,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { closeAllPopovers, toast } from "../ui";
import { ContextMenuSurface } from "./ContextMenuSurface";
import {
  resolveGlobalSections,
  type GlobalContextIcons,
  type GlobalContextSnapshot,
} from "./resolveGlobalSections";
import { getAttachedContextMenus, type ContextMenuSection } from "./types";

const NON_TEXT_INPUT_TYPES = new Set([
  "button",
  "checkbox",
  "color",
  "file",
  "hidden",
  "image",
  "radio",
  "range",
  "reset",
  "submit",
]);

/** 复制文本到剪贴板并提供统一的轻量 toast 反馈（含受限 WebView 降级回退） */
export async function copyTextWithFeedback(
  text: string,
  successMessage = "已复制到剪贴板",
  failMessage = "复制失败，请检查剪贴板权限"
): Promise<boolean> {
  if (!text) return false;
  try {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(text);
      toast.ok(successMessage);
      return true;
    }
  } catch {
    // 剪贴板 API 不可用时继续尝试 execCommand 回退
  }

  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "true");
    ta.style.position = "fixed";
    ta.style.left = "-9999px";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    if (ok) {
      toast.ok(successMessage);
      return true;
    }
  } catch {
    // ignore
  }
  toast.warn(failMessage);
  return false;
}

function isTextEditableElement(el: HTMLElement | null): boolean {
  if (!el) return false;
  if (el.isContentEditable) return true;
  if (el.tagName === "TEXTAREA") return true;
  if (el.tagName === "INPUT") {
    const type = ((el as HTMLInputElement).type || "text").toLowerCase();
    return !NON_TEXT_INPUT_TYPES.has(type);
  }
  return false;
}

function findEditableTarget(target: HTMLElement | null): HTMLElement | null {
  let cur: HTMLElement | null = target;
  while (cur) {
    if (isTextEditableElement(cur)) return cur;
    cur = cur.parentElement;
  }
  return null;
}

function resolveValidLinkHref(target: HTMLElement | null): string | null {
  const anchor = target?.closest("a[href]") as HTMLAnchorElement | null;
  if (!anchor) return null;
  const raw = anchor.getAttribute("href")?.trim();
  if (!raw) return null;
  try {
    const parsed = new URL(raw, window.location.href);
    if (
      parsed.protocol === "http:" ||
      parsed.protocol === "https:" ||
      parsed.protocol === "mailto:"
    ) {
      return parsed.href;
    }
  } catch {
    // 忽略非法链接
  }
  return null;
}

function resolveCodeBlockText(target: HTMLElement | null): string | null {
  const container = target?.closest(".zf-code-block, pre") as HTMLElement | null;
  if (!container) return null;
  // 排除代码块的头部操作按钮区域，避免右键点复制按钮自身又弹复制代码
  if (target?.closest("button")) return null;
  const codeEl = container.querySelector("pre code") ?? container.querySelector("code") ?? container;
  const text = (codeEl.textContent ?? "").replace(/\r\n/g, "\n");
  return text.trim().length > 0 ? text : null;
}

function captureEditableMeta(el: HTMLElement): {
  readOnly: boolean;
  disabled: boolean;
  hasSelection: boolean;
  selectionStart: number | null;
  selectionEnd: number | null;
} {
  if (el instanceof HTMLInputElement || el instanceof HTMLTextAreaElement) {
    const start = el.selectionStart;
    const end = el.selectionEnd;
    return {
      readOnly: el.readOnly,
      disabled: el.disabled,
      hasSelection: start !== null && end !== null && start !== end,
      selectionStart: start,
      selectionEnd: end,
    };
  }
  const sel = window.getSelection();
  const hasSelection = Boolean(
    sel &&
      !sel.isCollapsed &&
      sel.toString().length > 0 &&
      el.contains(sel.anchorNode)
  );
  return {
    readOnly: el.getAttribute("aria-readonly") === "true",
    disabled: el.getAttribute("aria-disabled") === "true",
    hasSelection,
    selectionStart: null,
    selectionEnd: null,
  };
}

interface ContextMenuBridge {
  registerQuoteToChatHandler: (handler: ((text: string) => void) | null) => () => void;
  closeMenu: () => void;
}

const ContextMenuBridgeContext = createContext<ContextMenuBridge | null>(null);

export function useContextMenuBridge(): ContextMenuBridge | null {
  return useContext(ContextMenuBridgeContext);
}

/** 供活跃会话页注册「引用到当前对话」处理器，卸载或失活时自动注销 */
export function useRegisterQuoteToChatHandler(
  handler: ((text: string) => void) | null,
  enabled = true
): void {
  const bridge = useContextMenuBridge();
  const handlerRef = useRef(handler);
  handlerRef.current = handler;

  useEffect(() => {
    if (!bridge || !enabled || !handler) return;
    return bridge.registerQuoteToChatHandler((text) => {
      handlerRef.current?.(text);
    });
  }, [bridge, enabled, Boolean(handler)]);
}

export interface ContextMenuProviderProps {
  children: ReactNode;
  onOpenCommandPalette: () => void;
  onRefreshView: () => void;
  onToggleSidebar: () => void;
  onToggleTheme: () => void;
  onOpenSettings: () => void;
  onRunEditCommand: (actionId: string, editable: HTMLElement | null) => void;
}

interface OpenMenuState {
  open: boolean;
  x: number;
  y: number;
  sections: ContextMenuSection[];
}

export function ContextMenuProvider({
  children,
  onOpenCommandPalette,
  onRefreshView,
  onToggleSidebar,
  onToggleTheme,
  onOpenSettings,
  onRunEditCommand,
}: ContextMenuProviderProps) {
  const { t } = useI18n();
  const [menuState, setMenuState] = useState<OpenMenuState>({
    open: false,
    x: 0,
    y: 0,
    sections: [],
  });

  const quoteHandlerRef = useRef<((text: string) => void) | null>(null);
  const actionsRef = useRef({
    onOpenCommandPalette,
    onRefreshView,
    onToggleSidebar,
    onToggleTheme,
    onOpenSettings,
    onRunEditCommand,
  });
  actionsRef.current = {
    onOpenCommandPalette,
    onRefreshView,
    onToggleSidebar,
    onToggleTheme,
    onOpenSettings,
    onRunEditCommand,
  };

  const tRef = useRef(t);
  tRef.current = t;

  const closeMenu = useCallback(() => {
    setMenuState((prev) => (prev.open ? { ...prev, open: false } : prev));
  }, []);

  const registerQuoteToChatHandler = useCallback(
    (handler: ((text: string) => void) | null) => {
      quoteHandlerRef.current = handler;
      return () => {
        if (quoteHandlerRef.current === handler) {
          quoteHandlerRef.current = null;
        }
      };
    },
    []
  );

  const bridge = useMemo<ContextMenuBridge>(
    () => ({ registerQuoteToChatHandler, closeMenu }),
    [registerQuoteToChatHandler, closeMenu]
  );

  useEffect(() => {
    const icons: GlobalContextIcons = {
      undo: <Undo2 size={13} strokeWidth={1.5} />,
      redo: <Redo2 size={13} strokeWidth={1.5} />,
      cut: <Scissors size={13} strokeWidth={1.5} />,
      copy: <Copy size={13} strokeWidth={1.5} />,
      paste: <ClipboardPaste size={13} strokeWidth={1.5} />,
      selectAll: <CheckSquare size={13} strokeWidth={1.5} />,
      quote: <Quote size={13} strokeWidth={1.5} />,
      openLink: <ExternalLink size={13} strokeWidth={1.5} />,
      copyLink: <Link2 size={13} strokeWidth={1.5} />,
      copyCode: <Code2 size={13} strokeWidth={1.5} />,
      commandPalette: <Command size={13} strokeWidth={1.5} />,
      refresh: <RefreshCw size={13} strokeWidth={1.5} />,
      toggleSidebar: <PanelLeft size={13} strokeWidth={1.5} />,
      toggleTheme: <SunMoon size={13} strokeWidth={1.5} />,
      settings: <Settings size={13} strokeWidth={1.5} />,
    };

    const handleGlobalContextMenu = (e: MouseEvent) => {
      // Shift + 右键放行原生 WebView/浏览器菜单，便于开发调试「检查元素」
      if (e.shiftKey) return;

      e.preventDefault();
      closeAllPopovers();

      const target = e.target instanceof HTMLElement ? e.target : null;
      const editableEl = findEditableTarget(target);
      const editableMeta = editableEl ? captureEditableMeta(editableEl) : null;
      const selectedText = editableEl ? "" : window.getSelection()?.toString().trim() ?? "";
      const linkHref = resolveValidLinkHref(target);
      const codeText = editableEl ? null : resolveCodeBlockText(target);

      const snapshot: GlobalContextSnapshot = {
        editable: editableMeta
          ? {
              readOnly: editableMeta.readOnly,
              disabled: editableMeta.disabled,
              hasSelection: editableMeta.hasSelection,
            }
          : null,
        selectedText,
        linkHref,
        codeText,
      };

      const restoreEditableSelection = () => {
        if (!editableEl || !document.contains(editableEl)) return;
        try {
          editableEl.focus({ preventScroll: true });
          if (
            (editableEl instanceof HTMLInputElement ||
              editableEl instanceof HTMLTextAreaElement) &&
            editableMeta?.selectionStart !== null &&
            editableMeta?.selectionEnd !== null &&
            editableMeta
          ) {
            editableEl.setSelectionRange(
              editableMeta.selectionStart,
              editableMeta.selectionEnd
            );
          }
        } catch {
          // 忽略不支持 selectionRange 的输入类型
        }
      };

      const tr = tRef.current;
      const acts = actionsRef.current;
      const contributions = getAttachedContextMenus(e);

      const sections = resolveGlobalSections(
        snapshot,
        contributions,
        {
          onUndo: () => {
            restoreEditableSelection();
            acts.onRunEditCommand("menu:undo", editableEl);
          },
          onRedo: () => {
            restoreEditableSelection();
            acts.onRunEditCommand("menu:redo", editableEl);
          },
          onCut: () => {
            restoreEditableSelection();
            acts.onRunEditCommand("menu:cut", editableEl);
          },
          onCopyEditable: () => {
            if (
              (editableEl instanceof HTMLInputElement ||
                editableEl instanceof HTMLTextAreaElement) &&
              editableMeta?.selectionStart !== null &&
              editableMeta?.selectionEnd !== null &&
              editableMeta &&
              editableMeta.selectionEnd > editableMeta.selectionStart
            ) {
              const snippet = editableEl.value.slice(
                editableMeta.selectionStart,
                editableMeta.selectionEnd
              );
              void copyTextWithFeedback(snippet, tr("ctx.copied"), tr("ctx.copyFailed"));
              return;
            }
            restoreEditableSelection();
            acts.onRunEditCommand("menu:copy", editableEl);
          },
          onPaste: () => {
            restoreEditableSelection();
            acts.onRunEditCommand("menu:paste", editableEl);
          },
          onSelectAll: () => {
            restoreEditableSelection();
            if (
              editableEl instanceof HTMLInputElement ||
              editableEl instanceof HTMLTextAreaElement
            ) {
              editableEl.select();
            } else {
              acts.onRunEditCommand("menu:select-all", editableEl);
            }
          },
          onCopyText: (text) => {
            void copyTextWithFeedback(text, tr("ctx.copied"), tr("ctx.copyFailed"));
          },
          onQuoteToChat: quoteHandlerRef.current
            ? (text) => {
                quoteHandlerRef.current?.(text);
                toast.ok(tr("ctx.quotedToChat"));
              }
            : null,
          onOpenLink: (href) => {
            void api.openExternalUrl(href).catch(() => {
              toast.warn(tr("about.openFailed"));
            });
          },
          onCopyLink: (href) => {
            void copyTextWithFeedback(href, tr("ctx.copiedLink"), tr("ctx.copyFailed"));
          },
          onCopyCode: (code) => {
            void copyTextWithFeedback(code, tr("ctx.copiedCode"), tr("ctx.copyFailed"));
          },
          onOpenCommandPalette: acts.onOpenCommandPalette,
          onRefreshView: acts.onRefreshView,
          onToggleSidebar: acts.onToggleSidebar,
          onToggleTheme: acts.onToggleTheme,
          onOpenSettings: acts.onOpenSettings,
        },
        {
          undo: tr("menu.undo"),
          redo: tr("menu.redo"),
          cut: tr("menu.cut"),
          copy: tr("menu.copy"),
          paste: tr("menu.paste"),
          selectAll: tr("menu.selectAll"),
          copySelection: tr("ctx.copySelection"),
          quoteToChat: tr("ctx.quoteToChat"),
          openLink: tr("ctx.openLink"),
          copyLink: tr("ctx.copyLink"),
          copyCode: tr("ctx.copyCode"),
          commandPalette: tr("menu.commandPalette"),
          refreshView: tr("ctx.refreshView"),
          toggleSidebar: tr("menu.toggleSidebar"),
          toggleTheme: tr("menu.toggleTheme"),
          openSettings: tr("menu.settings"),
        },
        icons
      );

      if (sections.length === 0) {
        setMenuState((prev) => (prev.open ? { ...prev, open: false } : prev));
        return;
      }

      setMenuState({
        open: true,
        x: e.clientX,
        y: e.clientY,
        sections,
      });
    };

    document.addEventListener("contextmenu", handleGlobalContextMenu);
    return () => {
      document.removeEventListener("contextmenu", handleGlobalContextMenu);
    };
  }, []);

  return (
    <ContextMenuBridgeContext.Provider value={bridge}>
      {children}
      <ContextMenuSurface
        open={menuState.open}
        x={menuState.x}
        y={menuState.y}
        sections={menuState.sections}
        ariaLabel={t("ctx.menuLabel")}
        onClose={closeMenu}
      />
    </ContextMenuBridgeContext.Provider>
  );
}
