import { describe, expect, test } from "bun:test";
import {
  computeMenuPosition,
  resolveGlobalSections,
  type GlobalContextActions,
  type GlobalContextLabels,
  type GlobalContextSnapshot,
} from "../src/components/context-menu/resolveGlobalSections";
import type { ContextMenuContribution } from "../src/components/context-menu/types";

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
    const undoItem = sections[0].items.find((i) => i.id === "edit:undo");
    const cutItem = sections[1].items.find((i) => i.id === "edit:cut");
    const copyItem = sections[1].items.find((i) => i.id === "edit:copy");
    const pasteItem = sections[1].items.find((i) => i.id === "edit:paste");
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

  test("命中专属区域且同时存在超链接与代码块时，专属操作在前、内容感知在后、空分组自动折叠", () => {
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

  test("终端声明 replaceEditSection 时跳过全局输入框与选区段", () => {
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
