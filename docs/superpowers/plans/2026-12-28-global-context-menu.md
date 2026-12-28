# ZeroFlow 全局上下文右键菜单实施计划

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 为 ZeroFlow 桌面端实现全局统一、应用内自绘的上下文右键菜单系统，根据右键位置与选中内容动态组合菜单项，并支持 `Shift + 右键` 放行原生菜单。

**Architecture:** 在应用根部挂载唯一 `<ContextMenuProvider>`，通过 `document` 冒泡监听 `contextmenu`；各业务组件使用 `attachContextMenu(e, contribution)` 将强类型专属操作挂载到原生事件（基于 `WeakMap`，不截断冒泡），再由纯函数 `resolveGlobalSections` 按「命中对象专属操作 → 内容感知操作（输入框/选区/链接/代码块）→ 全局空白兜底操作」自动分层归并，由 Portal 组件 `<ContextMenuSurface>` 完成边界翻转与键盘无障碍渲染。

**Tech Stack:** React 19, TypeScript 5.8, Vite 6, `@xyflow/react` 12, `@xterm/xterm` 6, `lucide-react`, `bun test`

## Global Constraints

- 严格遵守 `AGENTS.md`：中文对话与代码注释；严禁在任何提前 `return` 后调用 React Hooks；严禁硬编码颜色或阴影、严禁低于 `11px` 字号、严禁 `transition: all`、严禁装饰性 Emoji。
- 所有菜单项必须映射现有真实功能（无占位按钮）；跨平台快捷键使用 `formatModCombo` / `formatShortcut` 并加 `.zf-tabular`。
- 菜单图标统一使用 `lucide-react`，`size={13}`、`strokeWidth={1.5}`。
- 普通右键由 ZeroFlow 接管；`Shift + 右键` 不调用 `preventDefault()`，原样放行原生 WebView 菜单。
- 所有新增 i18n 文案同步维护 `apps/desktop/src/i18n/messages/zh-Hans.ts` 与 `apps/desktop/src/i18n/messages/en.ts`。
- 未经用户明确要求不执行 `git push`；注意工作区已有未提交改动时只暂存本任务相关文件。

---

### Task 1: 核心类型、纯函数解析引擎、样式令牌、i18n 与 Popover 互斥导出

**Files:**
- Modify: `apps/desktop/src/components/ui/Popover.tsx`
- Modify: `apps/desktop/src/components/ui/index.ts`
- Modify: `apps/desktop/src/styles/primitives.css`
- Modify: `apps/desktop/src/i18n/messages/zh-Hans.ts`
- Modify: `apps/desktop/src/i18n/messages/en.ts`
- Create: `apps/desktop/src/components/context-menu/types.ts`
- Create: `apps/desktop/src/components/context-menu/resolveGlobalSections.ts`
- Create: `apps/desktop/src/components/context-menu/resolveGlobalSections.test.ts`

**Interfaces:**
- Consumes: `Popover.tsx` 中的 `openPopoverStack`、`apps/desktop/src/platform/shortcuts.ts` 中的 `formatModCombo` / `formatShortcut`
- Produces:
  - `closeAllPopovers(): void`（从 `components/ui/Popover.tsx` 与 `components/ui/index.ts` 导出）
  - `ContextMenuItem`, `ContextMenuSection`, `ContextMenuContribution`, `attachContextMenu`, `getAttachedContextMenus`（从 `components/context-menu/types.ts` 导出）
  - `GlobalContextSnapshot`, `GlobalContextActions`, `GlobalContextLabels`, `computeMenuPosition`, `resolveGlobalSections`（从 `components/context-menu/resolveGlobalSections.ts` 导出）

- [ ] **Step 1: 编写 `types.ts` 定义核心菜单模型与 WeakMap 挂载辅助**

创建 `apps/desktop/src/components/context-menu/types.ts`：

```ts
import type { MouseEvent as ReactMouseEvent, ReactNode } from "react";

export interface ContextMenuItem {
  id: string;
  label: string;
  icon?: ReactNode;
  shortcut?: string;
  danger?: boolean;
  disabled?: boolean;
  hidden?: boolean;
  onSelect: () => void | Promise<void>;
}

export interface ContextMenuSection {
  id: string;
  items: ContextMenuItem[];
}

export interface ContextMenuContribution {
  /** 排序优先级，越大越靠前；同优先级按冒泡顺序（子元素优先于父元素） */
  priority?: number;
  sections: ContextMenuSection[];
  /** 是否接管基础编辑与选区段（如 xterm 终端自行管理复制粘贴） */
  replaceEditSection?: boolean;
  /** 是否抑制空白区兜底菜单，默认 true */
  suppressFallback?: boolean;
}

type ContextMenuEventLike =
  | MouseEvent
  | ReactMouseEvent<Element, MouseEvent>
  | { nativeEvent?: Event };

const eventContributions = new WeakMap<Event, ContextMenuContribution[]>();

function unwrapNativeEvent(event: ContextMenuEventLike): Event | null {
  if ("nativeEvent" in event && event.nativeEvent instanceof Event) {
    return event.nativeEvent;
  }
  if (event instanceof Event) {
    return event;
  }
  return null;
}

/**
 * 在冒泡阶段将当前业务区域的上下文菜单贡献附加到原生 contextmenu 事件上。
 * 不调用 stopPropagation，确保父级容器与全局内容感知段可协同归并。
 */
export function attachContextMenu(
  event: ContextMenuEventLike,
  contribution: ContextMenuContribution
): void {
  const nativeEv = unwrapNativeEvent(event);
  if (!nativeEv) return;
  const list = eventContributions.get(nativeEv);
  if (list) {
    list.push(contribution);
  } else {
    eventContributions.set(nativeEv, [contribution]);
  }
}

export function getAttachedContextMenus(event: Event): ContextMenuContribution[] {
  return eventContributions.get(event) ?? [];
}
```

- [ ] **Step 2: 编写 `resolveGlobalSections.test.ts`（先写失败测试）**

创建 `apps/desktop/src/components/context-menu/resolveGlobalSections.test.ts`：

```ts
import { describe, expect, test } from "bun:test";
import {
  computeMenuPosition,
  resolveGlobalSections,
  type GlobalContextActions,
  type GlobalContextLabels,
  type GlobalContextSnapshot,
} from "./resolveGlobalSections";
import type { ContextMenuContribution } from "./types";

const noop = () => {};

const baseLabels: GlobalContextLabels = {
  undo: "撤销",
  redo: "重做",
  cut: "剪切",
  copy: "复制",
  paste: "粘贴",
  selectAll: "全选",
  copySelection: "复制选中内容",
  quoteToChat: "引用到当前对话",
  openLink: "在默认浏览器中打开",
  copyLink: "复制链接地址",
  copyCode: "复制代码",
  commandPalette: "打开命令面板…",
  refreshView: "刷新当前视图",
  toggleSidebar: "切换侧边栏",
  toggleTheme: "切换明暗模式",
  openSettings: "打开设置…",
};

const baseActions: GlobalContextActions = {
  onUndo: noop,
  onRedo: noop,
  onCut: noop,
  onCopyEditable: noop,
  onPaste: noop,
  onSelectAll: noop,
  onCopyText: noop,
  onQuoteToChat: null,
  onOpenLink: noop,
  onCopyLink: noop,
  onCopyCode: noop,
  onOpenCommandPalette: noop,
  onRefreshView: noop,
  onToggleSidebar: noop,
  onToggleTheme: noop,
  onOpenSettings: noop,
};

function makeSnapshot(patch: Partial<GlobalContextSnapshot> = {}): GlobalContextSnapshot {
  return {
    editable: null,
    selectedText: "",
    linkHref: null,
    codeText: null,
    ...patch,
  };
}

describe("resolveGlobalSections", () => {
  test("空白区无任何贡献与内容时返回全局兜底分组", () => {
    const sections = resolveGlobalSections(makeSnapshot(), [], baseActions, baseLabels);
    expect(sections.map((s) => s.id)).toEqual(["global:primary", "global:view"]);
    expect(sections[0].items.map((i) => i.id)).toEqual([
      "global:command-palette",
      "global:refresh",
    ]);
  });

  test("输入框编辑场景返回撤销/重做、剪切/复制/粘贴、全选并尊重只读与选区状态", () => {
    const sections = resolveGlobalSections(
      makeSnapshot({
        editable: {
          readOnly: true,
          disabled: false,
          hasSelection: false,
        },
      }),
      [],
      baseActions,
      baseLabels
    );
    expect(sections.map((s) => s.id)).toEqual(["edit:history", "edit:clipboard", "edit:select"]);
    const cutItem = sections[1].items.find((i) => i.id === "edit:cut");
    const copyItem = sections[1].items.find((i) => i.id === "edit:copy");
    const pasteItem = sections[1].items.find((i) => i.id === "edit:paste");
    const undoItem = sections[0].items.find((i) => i.id === "edit:undo");
    expect(undoItem?.disabled).toBe(true);
    expect(cutItem?.disabled).toBe(true);
    expect(copyItem?.disabled).toBe(true);
    expect(pasteItem?.disabled).toBe(true);
  });

  test("非编辑区选中文字且在活跃会话页时，同时展示复制与引用到当前对话，且不展示空白兜底", () => {
    const sections = resolveGlobalSections(
      makeSnapshot({ selectedText: "hello world" }),
      [],
      { ...baseActions, onQuoteToChat: noop },
      baseLabels
    );
    expect(sections.map((s) => s.id)).toEqual(["content:selection"]);
    expect(sections[0].items.map((i) => i.id)).toEqual([
      "content:copy-selection",
      "content:quote-to-chat",
    ]);
  });

  test("命中专属区域且同时存在超链接与代码块时，专属操作在前、内容感知在后、空白兜底被抑制", () => {
    const contributions: ContextMenuContribution[] = [
      {
        priority: 0,
        sections: [
          {
            id: "inner:item",
            items: [{ id: "a", label: "内部操作", onSelect: noop }],
          },
          {
            id: "empty:section",
            items: [{ id: "hidden", label: "隐藏项", hidden: true, onSelect: noop }],
          },
        ],
      },
      {
        priority: 5,
        sections: [
          {
            id: "high:priority",
            items: [{ id: "b", label: "高优操作", onSelect: noop }],
          },
        ],
      },
    ];

    const sections = resolveGlobalSections(
      makeSnapshot({ linkHref: "https://example.com", codeText: "const x = 1;" }),
      contributions,
      baseActions,
      baseLabels
    );

    expect(sections.map((s) => s.id)).toEqual([
      "high:priority",
      "inner:item",
      "content:link",
      "content:code",
    ]);
  });

  test("终端声明 replaceEditSection 时跳过全局输入框/选区段", () => {
    const contributions: ContextMenuContribution[] = [
      {
        replaceEditSection: true,
        sections: [
          {
            id: "terminal:clipboard",
            items: [{ id: "term:copy", label: "复制", onSelect: noop }],
          },
        ],
      },
    ];
    const sections = resolveGlobalSections(
      makeSnapshot({
        editable: { readOnly: false, disabled: false, hasSelection: true },
        selectedText: "ls -la",
      }),
      contributions,
      baseActions,
      baseLabels
    );
    expect(sections.map((s) => s.id)).toEqual(["terminal:clipboard"]);
  });
});

describe("computeMenuPosition", () => {
  test("空间充足时在鼠标右下方展开并四舍五入取整", () => {
    const pos = computeMenuPosition({
      x: 120.4,
      y: 200.6,
      menuWidth: 220,
      menuHeight: 180,
      viewportWidth: 1280,
      viewportHeight: 800,
    });
    expect(pos).toEqual({ left: 120, top: 201, maxHeight: 784 });
  });

  test("靠近视口右下角时自动向左、向上翻转并保留 8px 边距", () => {
    const pos = computeMenuPosition({
      x: 1250,
      y: 780,
      menuWidth: 220,
      menuHeight: 240,
      viewportWidth: 1280,
      viewportHeight: 800,
    });
    expect(pos.left).toBe(1030);
    expect(pos.top).toBe(540);
  });

  test("菜单超出极小视口高度时钳制到安全边距内", () => {
    const pos = computeMenuPosition({
      x: 10,
      y: 10,
      menuWidth: 240,
      menuHeight: 500,
      viewportWidth: 300,
      viewportHeight: 320,
    });
    expect(pos.left).toBe(10);
    expect(pos.top).toBe(8);
    expect(pos.maxHeight).toBe(304);
  });
});
```

- [ ] **Step 3: 运行测试确认失败**

Run: `bun test apps/desktop/src/components/context-menu/resolveGlobalSections.test.ts`
Expected: FAIL（找不到 `./resolveGlobalSections`）

- [ ] **Step 4: 实现 `resolveGlobalSections.ts`**

创建 `apps/desktop/src/components/context-menu/resolveGlobalSections.ts`：

```ts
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
```

- [ ] **Step 5: 运行测试确认通过**

Run: `bun test apps/desktop/src/components/context-menu/resolveGlobalSections.test.ts`
Expected: PASS（全部测试用例通过）

- [ ] **Step 6: 导出 `closeAllPopovers`、补充 CSS 与双语 i18n 键值**

1. 在 `apps/desktop/src/components/ui/Popover.tsx` 中添加并导出：
```ts
/** 关闭所有已打开的 Portal Popover（如打开全局右键菜单前互斥清理） */
export function closeAllPopovers(): void {
  const snapshot = [...openPopoverStack];
  for (const entry of snapshot) {
    entry.close();
  }
}
```
并在 `apps/desktop/src/components/ui/index.ts` 同步导出 `closeAllPopovers`。

2. 在 `apps/desktop/src/styles/primitives.css` `.zf-dropdown-menu-item` 附近追加 `.zf-context-menu` 样式（全部引用 Design Tokens）：
```css
/* Global Context Menu */
.zf-context-menu {
  z-index: calc(var(--zf-z-popover) + 20);
  min-width: 196px;
  max-width: 280px;
  user-select: none;
}

.zf-context-menu .zf-dropdown-menu-item {
  min-height: 28px;
  padding: 4px 8px;
  gap: 16px;
}

.zf-context-menu .zf-dropdown-menu-item-icon {
  color: var(--zf-text-muted);
}

.zf-context-menu .zf-dropdown-menu-item:hover:not(:disabled) .zf-dropdown-menu-item-icon,
.zf-context-menu .zf-dropdown-menu-item:focus-visible .zf-dropdown-menu-item-icon {
  color: var(--zf-text-primary);
}

.zf-context-menu .zf-dropdown-menu-item.is-danger .zf-dropdown-menu-item-icon {
  color: var(--zf-err-fg);
}

.zf-context-menu .zf-dropdown-menu-item-meta {
  font-size: var(--zf-text-2xs);
  color: var(--zf-text-faint);
  flex-shrink: 0;
}
```

3. 在 `apps/desktop/src/i18n/messages/zh-Hans.ts` 与 `apps/desktop/src/i18n/messages/en.ts` 中新增 `ctx.*` 键值：
   - `ctx.menuLabel` / `ctx.copySelection` / `ctx.quoteToChat` / `ctx.openLink` / `ctx.copyLink` / `ctx.copyCode`
   - `ctx.refreshView` / `ctx.copied` / `ctx.copiedPath` / `ctx.copiedRelPath` / `ctx.copiedCode` / `ctx.copiedLink` / `ctx.copiedId` / `ctx.copiedTitle` / `ctx.copyFailed` / `ctx.pasteFailed` / `ctx.quotedToChat`
   - `ctx.newSession` / `ctx.expandSessions` / `ctx.collapseSessions` / `ctx.projectConfig` / `ctx.copyProjectPath` / `ctx.copyProjectId`
   - `ctx.openSession` / `ctx.copySessionTitle` / `ctx.copySessionId`
   - `ctx.closeTab` / `ctx.closeOtherTabs` / `ctx.closeRightTabs` / `ctx.maximizeBrowser` / `ctx.restoreBrowser` / `ctx.newTab`
   - `ctx.openFile` / `ctx.expandDir` / `ctx.collapseDir` / `ctx.refreshDir` / `ctx.copyRelPath` / `ctx.copyAbsPath` / `ctx.showHiddenFiles` / `ctx.hideHiddenFiles` / `ctx.refreshFileTree`
   - `ctx.clearTerminal` / `ctx.newTerminal` / `ctx.restartShell`
   - `ctx.enterSubworkflow` / `ctx.editNode` / `ctx.copyNodeId` / `ctx.deleteNode` / `ctx.editEdge` / `ctx.deleteEdge`
   - `ctx.backToParent` / `ctx.addTaskNode` / `ctx.addSubworkflow` / `ctx.autoLayout` / `ctx.fitView` / `ctx.exportPng`
   - `ctx.viewNodeTrace` / `ctx.focusNode` / `ctx.interruptNode`

---

### Task 2: 浮层渲染组件与全局 Provider（`ContextMenuSurface` + `ContextMenuProvider`）

**Files:**
- Create: `apps/desktop/src/components/context-menu/ContextMenuSurface.tsx`
- Create: `apps/desktop/src/components/context-menu/ContextMenuProvider.tsx`
- Create: `apps/desktop/src/components/context-menu/index.ts`
- Modify: `apps/desktop/src/App.tsx`

**Interfaces:**
- Consumes: Task 1 的 `types.ts`、`resolveGlobalSections.ts`、`closeAllPopovers`、`toast`、`useI18n`、`api.openExternalUrl`
- Produces:
  - `ContextMenuProvider`, `useContextMenuBridge`, `useRegisterQuoteToChatHandler`, `copyTextWithFeedback`, `attachContextMenu`（从 `components/context-menu/index.ts` 统一导出）

- [ ] **Step 1: 实现 `ContextMenuSurface.tsx`**

关键要点：
- Portal 渲染到 `document.body`，复用 `.zf-popover-surface.zf-dropdown-panel.zf-context-menu`；
- 首次打开使用 `useLayoutEffect` 与 `ResizeObserver` 调用 `computeMenuPosition` 实测宽高并更新位置；
- 监听捕获阶段 `pointerdown`（点击外部关闭）、`keydown`（`Escape` / `ArrowDown` / `ArrowUp` / `Home` / `End`）、外部 `scroll`、`resize`、`blur`；
- 按钮使用 `onMouseDown={(e) => e.preventDefault()}` 保护页面选区与输入焦点；
- 组件内部严格遵守 React Hooks 规则（所有 Hook 在 `if (!open) return null` 之前）。

- [ ] **Step 2: 实现 `ContextMenuProvider.tsx` 与 `index.ts`**

关键要点：
- 接收 `App.tsx` 传入的全局回调：`onOpenCommandPalette`、`onRefreshView`、`onToggleSidebar`、`onToggleTheme`、`onOpenSettings`、`runEditCommand`；
- 实现 DOM 快照采集函数 `captureGlobalContextSnapshot(event: MouseEvent)`：
  - 识别可编辑控件：`textarea`、非按钮/复选类 `input`（排除 `button`/`submit`/`reset`/`checkbox`/`radio`/`file`/`range`/`color`/`hidden`）、`isContentEditable`；读取 `readOnly`/`disabled` 以及是否存在选区（`selectionStart !== selectionEnd` 或 `window.getSelection()` 在该元素内非空）；
  - 识别非编辑区页面选区：检查 `window.getSelection()?.toString().trim()`，避免旧选区在其他完全无关位置弹出时通过 `selection.rangeCount > 0` 与常规体验平衡（只要页面有非空选区且点击的不是输入框即支持复制与引用）；
  - 识别超链接：`target.closest("a[href]")`，解析并仅放行 `http:` / `https:` / `mailto:`；
  - 识别代码块：`target.closest(".zf-code-block, pre")`，优先从内部 `code` 提取纯代码文本（避开复制按钮标签）；
- 在 `document` 冒泡阶段监听 `contextmenu`：
  - `if (e.shiftKey) return;`（放行原生调试菜单）
  - `e.preventDefault();`
  - `closeAllPopovers();`
  - 读取 `getAttachedContextMenus(e)`，经 `resolveGlobalSections` 生成最终分组；若为空则关闭已有菜单，否则打开新菜单；
- 导出 `copyTextWithFeedback(text, successMsg, failMsg)` 与 `useRegisterQuoteToChatHandler(handler)`。

- [ ] **Step 3: 在 `App.tsx` 根部挂载 `<ContextMenuProvider>`**

- 提取/复用 `handleRefreshCurrentView`（按当前 `tab` 刷新对应数据，如 `tower`/`flow`/`approvals` 刷新总览与审批列表等）；
- 将现有顶栏编辑命令封装函数 `runDocumentEditCommand` 传给 `<ContextMenuProvider>`；
- 用 `<ContextMenuProvider ...>` 包裹 `App` 渲染主体。

- [ ] **Step 4: 运行类型检查验证**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors

---

### Task 3: 侧边栏项目行与会话行右键菜单

**Files:**
- Modify: `apps/desktop/src/App.tsx`

**Interfaces:**
- Consumes: `attachContextMenu`, `copyTextWithFeedback`（来自 `components/context-menu`）

- [ ] **Step 1: 为侧边栏项目行（折叠态按钮 + 展开态 `.zf-project-row`）绑定 `onContextMenu`**

菜单项：
- 组 1：`新建会话…`、`展开会话列表` / `收起会话列表`（折叠态侧栏 `hidden: true`）
- 组 2：`项目配置…`、`复制项目路径`、`复制项目 ID`

- [ ] **Step 2: 为侧边栏会话行（`.zf-session-row`）绑定 `onContextMenu`**

菜单项：
- 组 1：`打开会话`（当前已处于该会话时 `disabled: true`）、`归档会话` / `取消归档`
- 组 2：`复制会话标题`、`复制会话 ID`
- 组 3：`删除会话…`（`danger: true`，复用 `setDeleteFlowAcknowledged(false); setDeleteFlowTarget({ workspaceId: ws.id, flow });`）

- [ ] **Step 3: 运行类型检查验证**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors

---

### Task 4: 会话页引用桥接、内容浏览器标签页、文件树与内嵌终端右键菜单

**Files:**
- Modify: `apps/desktop/src/components/chat/ChatComposer.tsx`
- Modify: `apps/desktop/src/components/browser/ContentBrowserPane.tsx`
- Modify: `apps/desktop/src/components/browser/WorkspaceFileTreePane.tsx`
- Modify: `apps/desktop/src/components/browser/WorkspaceTerminalPane.tsx`
- Modify: `apps/desktop/src/views/FlowDetailView.tsx`

**Interfaces:**
- Consumes: `attachContextMenu`, `copyTextWithFeedback`, `useRegisterQuoteToChatHandler`
- Produces:
  - `ChatComposer` 新增可选 prop `quotedInsertion?: { id: number; text: string } | null`（将 Markdown 引用块追加到现有草稿末尾并聚焦输入框，不覆盖已写内容）
  - `ContentBrowserTabBar` / `ContentBrowserPane` 新增可选回调 `onCloseOtherTabs?: (tabId: string) => void` 与 `onCloseRightTabs?: (tabId: string) => void`

- [ ] **Step 1: `ChatComposer.tsx` 支持 `quotedInsertion` 追加引用并聚焦**

在 `ChatComposer` 中新增 `lastQuoteIdRef` 与 `useEffect`：当收到新的 `quotedInsertion` 时，将引用文本按每行加 `> ` 前缀后拼接到当前 `text` 后（若已有文本自动补双换行），并聚焦 `textareaRef` 将光标置于末尾。

- [ ] **Step 2: `ContentBrowserPane.tsx` 为标签页绑定右键菜单**

在 `ContentBrowserTabBar` 的 `.zf-browser-tab` 上绑定 `onContextMenu`：
- 组 1：`关闭标签页`（`tabs.length <= 1` 禁用）、`关闭其他标签页`（`tabs.length <= 1 || !onCloseOtherTabs` 禁用）、`关闭右侧标签页`（右侧无标签或 `!onCloseRightTabs` 禁用）
- 组 2：`最大化内容浏览器` / `还原分屏`、`新建标签页`

- [ ] **Step 3: `WorkspaceFileTreePane.tsx` 为目录行、文件行、搜索命中行与面板容器绑定右键菜单**

- 目录行：`展开目录`/`收起目录`、`刷新此目录` | `复制相对路径`、`复制绝对路径`
- 文件行 & 搜索命中行：`打开文件` | `复制相对路径`、`复制绝对路径`
- 面板容器 `.zf-ft-root`（低优先级 `priority: -1`）：`显示隐藏文件`/`隐藏点文件`、`刷新文件树`（右键文件/目录时顺带附在下方，右键空白区时单独展示）

- [ ] **Step 4: `WorkspaceTerminalPane.tsx` 为终端画布绑定右键菜单**

在 `.zf-xterm-canvas` 上绑定 `onContextMenu`，设置 `replaceEditSection: true`：
- 组 1：`复制`（`!term?.hasSelection()` 禁用）、`粘贴`（读取 `navigator.clipboard.readText()`，Tauri 态调用 `api.ptyWrite(sessionId, text)`，预览态调用 `term.paste(text)`，读取失败弹 `toast.warn`）、`全选`（`term.selectAll()`）
- 组 2：`清屏` (`⌘ K`)、`新建终端标签页`（`hidden: !onNewTerminal`）、`重启 Shell`

- [ ] **Step 5: `FlowDetailView.tsx` 接入引用回调与批量关闭标签回调**

- 实现 `handleCloseOtherBrowserTabs(tabId)` 与 `handleCloseRightBrowserTabs(tabId)`，自动关闭被移除终端标签对应的 PTY 会话并同步更新 `activeBrowserTabId`；
- 仅在 `isVisible` 时通过 `useRegisterQuoteToChatHandler` 注册引用回调，触发 `setQuotedInsertion({ id: Date.now(), text })` 并提示 `toast.ok`；
- 透传 `onCloseOtherTabs`、`onCloseRightTabs` 给 `ContentBrowserTabBar` 与 `ContentBrowserPane`，透传 `quotedInsertion` 给 `ChatComposer`。

- [ ] **Step 6: 运行类型检查验证**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors

---

### Task 5: 编排工坊与运行态拓扑画布右键菜单

**Files:**
- Modify: `apps/desktop/src/views/WorkflowStudioView.tsx`
- Modify: `apps/desktop/src/components/flow/FlowTopologyGraph.tsx`

**Interfaces:**
- Consumes: `attachContextMenu`, `copyTextWithFeedback`

- [ ] **Step 1: `WorkflowStudioView.tsx` 接入节点、连线、画布空白右键菜单**

在 `<ReactFlow>` 上绑定：
- `onNodeContextMenu={(e, node) => ...}`：
  - 先调用 `selectNode(node.id)`；
  - 组 1：`进入子流程`（仅 `node.data.kind === "workflow"`）、`编辑节点属性`（选中并展开右侧属性面板）、`复制节点 ID`；
  - 组 2：`删除节点`（`danger: true`，`disabled: isCurrentBuiltin || node.data.kind === "start" || node.data.kind === "end"`）。
- `onEdgeContextMenu={(e, edge) => ...}`：
  - 先调用 `selectEdge(edge.id)`；
  - 组 1：`编辑连线属性`；
  - 组 2：`删除连线`（`danger: true`，`disabled: isCurrentBuiltin`）。
- `onPaneContextMenu={(e) => ...}`：
  - 组 1：`返回上一级`（`hidden: scopePath.length === 0`）、`添加任务节点`（`disabled: isCurrentBuiltin`）、`添加子流程`（`disabled: isCurrentBuiltin`）；
  - 组 2：`自动拓扑布局`（`disabled: isCurrentBuiltin`）、`适应画布视图`（`rfInstanceRef.current?.fitView({ padding: 0.2, duration: 220 })`）；
  - 组 3：`撤销`（`disabled: isCurrentBuiltin || undoStack.length === 0`）、`重做`（`disabled: isCurrentBuiltin || redoStack.length === 0`）；
  - 组 4：`导出画布图片 (PNG)`（`disabled: exportingImage`）。

- [ ] **Step 2: `FlowTopologyGraph.tsx` 接入运行态节点与画布空白右键菜单**

在 `<ReactFlow>` 上绑定：
- `onNodeContextMenu={(e, n) => ...}`：
  - 判断是否子流程/组节点、是否运行中节点（`activeKeySet.has(n.id) || runningContainerSet.has(n.id) || LIVE_BUSY_NODE_STATUSES.has(n.data.node.status)`）；
  - 组 1：`进入子流程`（可进入子流程时）或 `查看节点轨迹`（普通任务节点且有 `onSelectNode`）、`高亮聚焦节点`（调用 `onHighlightNode?.(n.id) ?? onSelectNode(n.id)`）、`复制节点 ID`；
  - 组 2：`中止该节点`（`danger: true`，仅节点运行中且提供 `onInterruptNode` 时显示）。
- `onPaneContextMenu={(e) => ...}`：
  - 组 1：`返回上一级`（仅处于子流程作用域内显示）、`适应画布视图`、`导出画布图片 (PNG)`。

- [ ] **Step 3: 运行类型检查验证**

Run: `cd apps/desktop && npx tsc --noEmit`
Expected: 0 errors

---

### Task 6: 全量编译、单测回归与浏览器实景核查

**Files:**
- Verify all modified and newly created files.

- [ ] **Step 1: 运行单元测试 + TypeScript 类型检查 + Vite 生产构建**

Run:
```bash
bun test apps/desktop/src/components/context-menu/resolveGlobalSections.test.ts && cd apps/desktop && npx tsc --noEmit && npm run build
```
Expected: 全部测试通过，0 TypeScript errors，Vite 构建成功。

- [ ] **Step 2: 样式与红线自检**

检查新增文件中无硬编码色值、无 `transition: all`、无低于 `11px` 字号、无装饰性 Emoji、无条件渲染后 Hook 调用。

- [ ] **Step 3: 浏览器双模式实景核查（`http://localhost:1420`）**

启动本地 Vite dev server（如未运行）并委派浏览器核查：
- 亮/暗双模式视觉对比度、边框与危险项样式；
- 空白区、文本选区（含引用到当前对话）、输入框、超链接、代码块；
- 侧边栏项目行与会话行；
- 内容浏览器标签页（关闭其他/关闭右侧）、文件树、内嵌终端与拓扑画布；
- 编排工坊节点、连线、画布空白（含只读内置模板禁用态）；
- 视口右下角自动翻转、方向键 + Esc 键盘导航、`Shift + 右键` 放行行为与控制台零报错。
