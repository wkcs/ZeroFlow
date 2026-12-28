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
  /** 排序优先级，越大越靠前；同优先级按 DOM 冒泡从内到外顺序排列 */
  priority?: number;
  sections: ContextMenuSection[];
  /** 是否接管基础编辑与选区段（如 xterm 终端自行管理选区复制粘贴） */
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
