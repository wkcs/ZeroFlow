import { formatModCombo, formatShortcut } from "../../platform";
import type { ContextMenuContribution, ContextMenuItem, ContextMenuSection } from "./types";

export interface EditableSnapshot {
  readOnly: boolean;
  disabled: boolean;
  hasSelection: boolean;
}

export interface GlobalContextSnapshot {
  editable: EditableSnapshot | null;
  selectedText: string;
  linkHref: string | null;
  codeText: string | null;
}

export interface GlobalContextLabels {
  undo: string;
  redo: string;
  cut: string;
  copy: string;
  paste: string;
  selectAll: string;
  copySelection: string;
  quoteToChat: string;
  openLink: string;
  copyLink: string;
  copyCode: string;
  commandPalette: string;
  refreshView: string;
  toggleSidebar: string;
  toggleTheme: string;
  openSettings: string;
}

export interface GlobalContextIcons {
  undo?: ContextMenuItem["icon"];
  redo?: ContextMenuItem["icon"];
  cut?: ContextMenuItem["icon"];
  copy?: ContextMenuItem["icon"];
  paste?: ContextMenuItem["icon"];
  selectAll?: ContextMenuItem["icon"];
  quote?: ContextMenuItem["icon"];
  openLink?: ContextMenuItem["icon"];
  copyLink?: ContextMenuItem["icon"];
  copyCode?: ContextMenuItem["icon"];
  commandPalette?: ContextMenuItem["icon"];
  refresh?: ContextMenuItem["icon"];
  toggleSidebar?: ContextMenuItem["icon"];
  toggleTheme?: ContextMenuItem["icon"];
  settings?: ContextMenuItem["icon"];
}

export interface GlobalContextActions {
  onUndo: () => void;
  onRedo: () => void;
  onCut: () => void;
  onCopyEditable: () => void;
  onPaste: () => void;
  onSelectAll: () => void;
  onCopyText: (text: string) => void;
  onQuoteToChat: ((text: string) => void) | null;
  onOpenLink: (href: string) => void;
  onCopyLink: (href: string) => void;
  onCopyCode: (code: string) => void;
  onOpenCommandPalette: () => void;
  onRefreshView: () => void;
  onToggleSidebar: () => void;
  onToggleTheme: () => void;
  onOpenSettings: () => void;
}

export interface MenuPositionInput {
  x: number;
  y: number;
  menuWidth: number;
  menuHeight: number;
  viewportWidth: number;
  viewportHeight: number;
  margin?: number;
}

export interface ComputedMenuPosition {
  left: number;
  top: number;
  maxHeight: number;
}

/** 计算右键菜单在视口内的安全坐标：右侧/底部不足时自动向左/向上翻转并取整防模糊 */
export function computeMenuPosition({
  x,
  y,
  menuWidth,
  menuHeight,
  viewportWidth,
  viewportHeight,
  margin = 8,
}: MenuPositionInput): ComputedMenuPosition {
  const maxHeight = Math.max(120, Math.round(viewportHeight - margin * 2));
  const clampedHeight = Math.min(menuHeight, maxHeight);

  let left = x;
  if (x + menuWidth > viewportWidth - margin) {
    left = x - menuWidth;
  }
  left = Math.max(margin, Math.min(left, viewportWidth - menuWidth - margin));

  let top = y;
  if (y + clampedHeight > viewportHeight - margin) {
    top = y - clampedHeight;
  }
  top = Math.max(margin, Math.min(top, viewportHeight - clampedHeight - margin));

  return {
    left: Math.round(left),
    top: Math.round(top),
    maxHeight,
  };
}

function normalizeSections(sections: ContextMenuSection[]): ContextMenuSection[] {
  const seenItemIds = new Set<string>();
  const out: ContextMenuSection[] = [];
  for (const sec of sections) {
    const visibleItems = sec.items.filter((item) => {
      if (item.hidden) return false;
      if (seenItemIds.has(item.id)) return false;
      seenItemIds.add(item.id);
      return true;
    });
    if (visibleItems.length > 0) {
      out.push({ id: sec.id, items: visibleItems });
    }
  }
  return out;
}

/**
 * 分层归并右键菜单分组：
 * 1. 业务专属区域贡献（按 priority 降序，同级按 DOM 冒泡从内到外）
 * 2. 内容感知操作（可编辑控件 / 非编辑区选区 / 超链接 / 代码块）
 * 3. 全局空白区兜底操作（仅在未被专属区域抑制且无内容感知段时出现）
 */
export function resolveGlobalSections(
  snapshot: GlobalContextSnapshot,
  contributions: ContextMenuContribution[],
  actions: GlobalContextActions,
  labels: GlobalContextLabels,
  icons: GlobalContextIcons = {}
): ContextMenuSection[] {
  const indexed = contributions.map((c, idx) => ({ c, idx }));
  indexed.sort((a, b) => (b.c.priority ?? 0) - (a.c.priority ?? 0) || a.idx - b.idx);

  const areaSections: ContextMenuSection[] = [];
  let replaceEditSection = false;
  let suppressFallback = false;

  for (const { c } of indexed) {
    if (c.replaceEditSection) replaceEditSection = true;
    if (c.suppressFallback !== false) suppressFallback = true;
    areaSections.push(...c.sections);
  }

  const contentSections: ContextMenuSection[] = [];

  if (!replaceEditSection) {
    if (snapshot.editable) {
      const { readOnly, disabled, hasSelection } = snapshot.editable;
      const canModify = !readOnly && !disabled;
      contentSections.push(
        {
          id: "edit:history",
          items: [
            {
              id: "edit:undo",
              label: labels.undo,
              icon: icons.undo,
              shortcut: formatModCombo("Z"),
              disabled: !canModify,
              onSelect: actions.onUndo,
            },
            {
              id: "edit:redo",
              label: labels.redo,
              icon: icons.redo,
              shortcut: formatModCombo("Z", { shift: true }),
              disabled: !canModify,
              onSelect: actions.onRedo,
            },
          ],
        },
        {
          id: "edit:clipboard",
          items: [
            {
              id: "edit:cut",
              label: labels.cut,
              icon: icons.cut,
              shortcut: formatModCombo("X"),
              disabled: !canModify || !hasSelection,
              onSelect: actions.onCut,
            },
            {
              id: "edit:copy",
              label: labels.copy,
              icon: icons.copy,
              shortcut: formatModCombo("C"),
              disabled: !hasSelection,
              onSelect: actions.onCopyEditable,
            },
            {
              id: "edit:paste",
              label: labels.paste,
              icon: icons.paste,
              shortcut: formatModCombo("V"),
              disabled: !canModify,
              onSelect: actions.onPaste,
            },
          ],
        },
        {
          id: "edit:select",
          items: [
            {
              id: "edit:select-all",
              label: labels.selectAll,
              icon: icons.selectAll,
              shortcut: formatModCombo("A"),
              disabled,
              onSelect: actions.onSelectAll,
            },
          ],
        }
      );
    } else if (snapshot.selectedText.trim().length > 0) {
      const text = snapshot.selectedText.trim();
      const selItems: ContextMenuItem[] = [
        {
          id: "content:copy-selection",
          label: labels.copySelection,
          icon: icons.copy,
          shortcut: formatModCombo("C"),
          onSelect: () => actions.onCopyText(text),
        },
      ];
      if (actions.onQuoteToChat) {
        const quoteFn = actions.onQuoteToChat;
        selItems.push({
          id: "content:quote-to-chat",
          label: labels.quoteToChat,
          icon: icons.quote,
          onSelect: () => quoteFn(text),
        });
      }
      contentSections.push({
        id: "content:selection",
        items: selItems,
      });
    }
  }

  if (snapshot.linkHref) {
    const href = snapshot.linkHref;
    contentSections.push({
      id: "content:link",
      items: [
        {
          id: "content:open-link",
          label: labels.openLink,
          icon: icons.openLink,
          onSelect: () => actions.onOpenLink(href),
        },
        {
          id: "content:copy-link",
          label: labels.copyLink,
          icon: icons.copyLink,
          onSelect: () => actions.onCopyLink(href),
        },
      ],
    });
  }

  if (snapshot.codeText && snapshot.codeText.trim().length > 0) {
    const code = snapshot.codeText;
    contentSections.push({
      id: "content:code",
      items: [
        {
          id: "content:copy-code",
          label: labels.copyCode,
          icon: icons.copyCode,
          onSelect: () => actions.onCopyCode(code),
        },
      ],
    });
  }

  const normalizedArea = normalizeSections(areaSections);
  const normalizedContent = normalizeSections(contentSections);

  if (normalizedArea.length > 0 || normalizedContent.length > 0) {
    return normalizeSections([...normalizedArea, ...normalizedContent]);
  }

  if (suppressFallback) {
    return [];
  }

  return normalizeSections([
    {
      id: "global:primary",
      items: [
        {
          id: "global:command-palette",
          label: labels.commandPalette,
          icon: icons.commandPalette,
          shortcut: formatShortcut("commandPalette"),
          onSelect: actions.onOpenCommandPalette,
        },
        {
          id: "global:refresh",
          label: labels.refreshView,
          icon: icons.refresh,
          onSelect: actions.onRefreshView,
        },
      ],
    },
    {
      id: "global:view",
      items: [
        {
          id: "global:toggle-sidebar",
          label: labels.toggleSidebar,
          icon: icons.toggleSidebar,
          shortcut: formatShortcut("toggleSidebar"),
          onSelect: actions.onToggleSidebar,
        },
        {
          id: "global:toggle-theme",
          label: labels.toggleTheme,
          icon: icons.toggleTheme,
          shortcut: formatShortcut("toggleTheme"),
          onSelect: actions.onToggleTheme,
        },
        {
          id: "global:open-settings",
          label: labels.openSettings,
          icon: icons.settings,
          shortcut: formatShortcut("openSettings"),
          onSelect: actions.onOpenSettings,
        },
      ],
    },
  ]);
}
