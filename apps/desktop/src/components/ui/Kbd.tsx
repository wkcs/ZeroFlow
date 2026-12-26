import { formatShortcut, type ShortcutId } from "../../platform";

export interface KbdProps {
  /** 注册表快捷键 ID（自动按当前操作系统格式化） */
  shortcut?: ShortcutId;
  /** 自定义键帽文本 */
  label?: string;
  className?: string;
}

/** 统一跨平台机械键帽组件。 */
export function Kbd({ shortcut, label, className = "" }: KbdProps) {
  const text = shortcut ? formatShortcut(shortcut) : label ?? "";
  return <kbd className={`zf-kbd ${className}`.trim()}>{text}</kbd>;
}
