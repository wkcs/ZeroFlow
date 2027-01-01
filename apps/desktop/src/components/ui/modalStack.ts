/**
 * 轻量全局弹窗栈：
 * 用于协调嵌套弹窗（例如独立设置弹窗内部继续打开插件确认弹窗）时的 Escape 键行为，
 * 确保每次按下 Escape 仅关闭当前最顶层的弹窗。
 */
const activeModalStack: symbol[] = [];

/** 注册一个已打开的弹窗至栈顶，返回对应的注销函数。 */
export function registerModal(id: symbol): () => void {
  const existingIdx = activeModalStack.indexOf(id);
  if (existingIdx !== -1) {
    activeModalStack.splice(existingIdx, 1);
  }
  activeModalStack.push(id);
  return () => {
    const idx = activeModalStack.indexOf(id);
    if (idx !== -1) {
      activeModalStack.splice(idx, 1);
    }
  };
}

/** 判断指定弹窗当前是否位于全局弹窗栈最顶层。 */
export function isTopModal(id: symbol): boolean {
  return activeModalStack.length > 0 && activeModalStack[activeModalStack.length - 1] === id;
}

/** 仅供单元测试重置全局弹窗栈状态。 */
export function clearModalStackForTest(): void {
  activeModalStack.length = 0;
}
