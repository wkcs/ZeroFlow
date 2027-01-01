/**
 * 全站单一权威快捷键注册表与跨平台格式化/匹配工具。
 * - macOS：主键为 Meta (⌘)，并输出原生符号（⌘ K、⇧ ⌘ R、⌘ ↵ 等，修饰符与主键间保留呼吸间距）
 * - Windows / Linux：主键为 Ctrl，并输出标准文本组合（Ctrl+K、Ctrl+Shift+R、Ctrl+Enter 等）
 */

import { getPlatformOS, isMacOS, type PlatformOS } from "./os";

export interface ShortcutDef {
  /** 按键标识（统一小写），如 "k"、","、"enter"、"z" */
  key: string;
  /** 键帽显示字符 */
  label: string;
  /** 是否需要主修饰键（macOS 为 ⌘，Win/Linux 为 Ctrl） */
  mod?: boolean;
  /** 是否需要 Shift */
  shift?: boolean;
  /** 是否需要 Alt / Option */
  alt?: boolean;
  /** macOS Tauri 下是否已由原生全局菜单栏接管 */
  menuOwnedOnMac?: boolean;
  /** Windows / Linux 下是否额外接受 Ctrl+Y 等别名 */
  winAlias?: { key: string; mod?: boolean; shift?: boolean };
}

export const SHORTCUTS = {
  commandPalette: { key: "k", label: "K", mod: true, menuOwnedOnMac: true },
  openSettings: { key: ",", label: ",", mod: true, menuOwnedOnMac: true },
  toggleSidebar: { key: "b", label: "B", mod: true, menuOwnedOnMac: true },
  remoteConnect: { key: "r", label: "R", mod: true, shift: true, menuOwnedOnMac: true },
  toggleTheme: { key: "l", label: "L", mod: true, shift: true, menuOwnedOnMac: true },
  addWorkspace: { key: "o", label: "O", mod: true, menuOwnedOnMac: true },
  newWindow: { key: "n", label: "N", mod: true, shift: true, menuOwnedOnMac: true },
  toggleFullscreen: { key: "f11", label: "F11", menuOwnedOnMac: true },
  navTower: { key: "1", label: "1", mod: true, menuOwnedOnMac: true },
  navApprovals: { key: "2", label: "2", mod: true, menuOwnedOnMac: true },
  navOps: { key: "3", label: "3", mod: true, menuOwnedOnMac: true },
  navStudio: { key: "4", label: "4", mod: true, menuOwnedOnMac: true },
  navMarket: { key: "5", label: "5", mod: true, menuOwnedOnMac: true },
  studioSave: { key: "s", label: "S", mod: true },
  studioUndo: { key: "z", label: "Z", mod: true },
  studioRedo: {
    key: "z",
    label: "Z",
    mod: true,
    shift: true,
    winAlias: { key: "y", mod: true },
  },
  studioCopy: { key: "c", label: "C", mod: true },
  studioPaste: { key: "v", label: "V", mod: true },
  studioDuplicate: { key: "d", label: "D", mod: true },
  studioFitView: { key: "0", label: "0", mod: true },
  composerSteer: { key: "enter", label: "Enter", mod: true },
  composerPaste: { key: "v", label: "V", mod: true },
  inlineSave: { key: "enter", label: "Enter", mod: true },
  copilotGenerate: { key: "enter", label: "Enter", mod: true },
  agentSave: { key: "s", label: "S", mod: true },
  skillSave: { key: "s", label: "S", mod: true },
  mcpSave: { key: "s", label: "S", mod: true },
  cyclePermissionMode: { key: "tab", label: "Tab", shift: true },
} as const satisfies Record<string, ShortcutDef>;

export type ShortcutId = keyof typeof SHORTCUTS;

type KeyEventLike = Pick<
  KeyboardEvent,
  "key" | "metaKey" | "ctrlKey" | "shiftKey" | "altKey"
>;

/** 判断事件是否严格按下当前平台的主修饰键（避免 macOS 误响应 Ctrl 或 Win 误响应 Meta）。 */
export function matchesModKey(
  e: Pick<KeyboardEvent, "metaKey" | "ctrlKey">,
  os: PlatformOS = getPlatformOS()
): boolean {
  return isMacOS(os) ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
}

/** 校验键盘事件是否匹配指定快捷键 ID。 */
export function matchesShortcut(
  e: KeyEventLike,
  id: ShortcutId,
  os: PlatformOS = getPlatformOS()
): boolean {
  const def: ShortcutDef = SHORTCUTS[id];
  const pressed = e.key.toLowerCase();

  // 检查主定义
  const modOk = def.mod ? matchesModKey(e, os) : !e.metaKey && !e.ctrlKey;
  const shiftOk = Boolean(def.shift) === e.shiftKey;
  const altOk = Boolean(def.alt) === e.altKey;
  if (modOk && shiftOk && altOk && pressed === def.key) {
    return true;
  }

  // 非 macOS 下允许兼容别名（例如 Ctrl+Y 重做）
  if (!isMacOS(os) && def.winAlias) {
    const aliasModOk = def.winAlias.mod ? matchesModKey(e, os) : !e.metaKey && !e.ctrlKey;
    const aliasShiftOk = Boolean(def.winAlias.shift) === e.shiftKey;
    if (aliasModOk && aliasShiftOk && !e.altKey && pressed === def.winAlias.key) {
      return true;
    }
  }

  return false;
}

function macKeySymbol(label: string): string {
  switch (label.toLowerCase()) {
    case "enter":
      return "↵";
    case "esc":
    case "escape":
      return "⎋";
    case "backspace":
      return "⌫";
    default:
      return label;
  }
}

/** 按操作系统格式化任意 `mod` 组合快捷键文本。 */
export function formatModCombo(
  keyLabel: string,
  opts: { shift?: boolean; alt?: boolean } = {},
  os: PlatformOS = getPlatformOS()
): string {
  if (isMacOS(os)) {
    const parts: string[] = [];
    if (opts.alt) parts.push("⌥");
    if (opts.shift) parts.push("⇧");
    parts.push("⌘");
    parts.push(macKeySymbol(keyLabel));
    // 键位间保留空格，避免 11px 键帽内修饰符与主键字符粘连
    return parts.join(" ");
  }
  const parts: string[] = ["Ctrl"];
  if (opts.alt) parts.push("Alt");
  if (opts.shift) parts.push("Shift");
  parts.push(keyLabel);
  return parts.join("+");
}

/** 格式化注册表中指定快捷键的显示文本。 */
export function formatShortcut(id: ShortcutId, os: PlatformOS = getPlatformOS()): string {
  const def: ShortcutDef = SHORTCUTS[id];
  if (!def.mod) {
    if (isMacOS(os)) {
      const parts: string[] = [];
      if (def.alt) parts.push("⌥");
      if (def.shift) parts.push("⇧");
      parts.push(macKeySymbol(def.label));
      return parts.join(" ");
    }
    const parts: string[] = [];
    if (def.alt) parts.push("Alt");
    if (def.shift) parts.push("Shift");
    parts.push(def.label);
    return parts.join("+");
  }
  return formatModCombo(def.label, { shift: def.shift, alt: def.alt }, os);
}
