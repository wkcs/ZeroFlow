import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useState,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

interface TitlebarSlotContextValue {
  slotEl: HTMLElement | null;
  setSlotEl: (el: HTMLElement | null) => void;
  hasCustomContent: boolean;
  register: () => () => void;
}

const TitlebarSlotContext = createContext<TitlebarSlotContextValue | null>(null);

/** 提供全局窗口顶栏插槽，允许当前激活页面将自己的顶栏无缝融入原生标题栏 */
export function TitlebarSlotProvider({ children }: { children: ReactNode }) {
  const [slotEl, setSlotEl] = useState<HTMLElement | null>(null);
  const [activeCount, setActiveCount] = useState(0);

  const register = useCallback(() => {
    setActiveCount((c) => c + 1);
    return () => {
      setActiveCount((c) => Math.max(0, c - 1));
    };
  }, []);

  const value = useMemo<TitlebarSlotContextValue>(
    () => ({
      slotEl,
      setSlotEl,
      hasCustomContent: activeCount > 0,
      register,
    }),
    [slotEl, activeCount, register]
  );

  return (
    <TitlebarSlotContext.Provider value={value}>
      {children}
    </TitlebarSlotContext.Provider>
  );
}

export function useTitlebarSlot() {
  return useContext(TitlebarSlotContext);
}

/**
 * 将子节点 Portal 渲染到窗口顶栏插槽区域。
 * 当组件卸载或 `active` 为 `false` 时自动释放，恢复默认标题面包屑。
 */
export function TitlebarPortal({
  active = true,
  children,
}: {
  active?: boolean;
  children: ReactNode;
}) {
  const ctx = useContext(TitlebarSlotContext);
  const register = ctx?.register;

  useEffect(() => {
    if (!active || !register) return;
    return register();
  }, [active, register]);

  if (!active || !ctx?.slotEl) return null;
  return createPortal(children, ctx.slotEl);
}
