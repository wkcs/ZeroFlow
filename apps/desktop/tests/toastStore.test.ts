import { afterEach, describe, expect, test } from "bun:test";
import {
  DEFAULT_TOAST_DURATION_MS,
  MAX_VISIBLE_TOASTS,
  dismissToast,
  getToastItems,
  resetToastStoreForTest,
  setToastHovered,
  showToast,
  toast,
  type ToastTimerScheduler,
} from "../src/components/ui/toastStore";

interface ScheduledTask {
  id: number;
  runAt: number;
  callback: () => void;
  cancelled: boolean;
}

function createFakeClock() {
  let now = 0;
  let nextId = 1;
  const tasks = new Map<number, ScheduledTask>();

  const scheduler: ToastTimerScheduler = {
    setTimeout(callback, ms) {
      const id = nextId++;
      tasks.set(id, {
        id,
        runAt: now + ms,
        callback,
        cancelled: false,
      });
      return id as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimeout(handle) {
      const id = handle as unknown as number;
      const task = tasks.get(id);
      if (task) {
        task.cancelled = true;
        tasks.delete(id);
      }
    },
  };

  function advanceBy(ms: number): void {
    const target = now + ms;
    while (true) {
      let nextTask: ScheduledTask | null = null;
      for (const task of tasks.values()) {
        if (task.cancelled || task.runAt > target) continue;
        if (!nextTask || task.runAt < nextTask.runAt || (task.runAt === nextTask.runAt && task.id < nextTask.id)) {
          nextTask = task;
        }
      }
      if (!nextTask) break;
      now = nextTask.runAt;
      tasks.delete(nextTask.id);
      if (!nextTask.cancelled) {
        nextTask.callback();
      }
    }
    now = target;
  }

  return {
    scheduler,
    advanceBy,
    pendingCount: () => tasks.size,
  };
}

afterEach(() => {
  resetToastStoreForTest();
});

describe("toastStore", () => {
  test("默认停留时间为 2000ms，未满 2s 不消失，到达 2s 自动消失", () => {
    const clock = createFakeClock();
    resetToastStoreForTest(clock.scheduler);

    expect(DEFAULT_TOAST_DURATION_MS).toBe(2000);
    const id = toast.ok("已保存配置");
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    clock.advanceBy(1999);
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    clock.advanceBy(1);
    expect(getToastItems()).toEqual([]);
    expect(clock.pendingCount()).toBe(0);
  });

  test("鼠标悬停期间到达 2s 后不消失，鼠标移出后立即消失", () => {
    const clock = createFakeClock();
    resetToastStoreForTest(clock.scheduler);

    const id = toast.info("正在同步工作区");
    clock.advanceBy(500);
    setToastHovered(id, true);

    // 超过原定 2000ms 后仍保持显示
    clock.advanceBy(3000);
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    // 鼠标移出后因为时间已到，立即消失
    setToastHovered(id, false);
    expect(getToastItems()).toEqual([]);
    expect(clock.pendingCount()).toBe(0);
  });

  test("鼠标在到期前悬停并提前移出时，不会提前消失，仍按原定 2s 消失", () => {
    const clock = createFakeClock();
    resetToastStoreForTest(clock.scheduler);

    const id = toast.warn("存在未保存变更");
    clock.advanceBy(400);
    setToastHovered(id, true);

    clock.advanceBy(800);
    setToastHovered(id, false);
    // 此时仅过去 1200ms，移出后不应提前消失
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    clock.advanceBy(799);
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    clock.advanceBy(1);
    expect(getToastItems()).toEqual([]);
  });

  test("多次移入移出后，在到期时处于悬停状态仍可正确延后至最终移出立即消失", () => {
    const clock = createFakeClock();
    resetToastStoreForTest(clock.scheduler);

    const id = toast.err("连接超时");
    clock.advanceBy(300);
    setToastHovered(id, true);
    clock.advanceBy(400);
    setToastHovered(id, false);
    clock.advanceBy(1100);
    // 1800ms 时再次悬停
    setToastHovered(id, true);

    clock.advanceBy(500);
    // 2300ms 仍在悬停，保持不消失
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    setToastHovered(id, false);
    expect(getToastItems()).toEqual([]);
  });

  test("durationMs <= 0 的常驻通知在悬停与移出后不会自动消失", () => {
    const clock = createFakeClock();
    resetToastStoreForTest(clock.scheduler);

    const id = showToast("info", "常驻提示", 0);
    setToastHovered(id, true);
    clock.advanceBy(10000);
    setToastHovered(id, false);
    expect(getToastItems().map((item) => item.id)).toEqual([id]);

    dismissToast(id);
    expect(getToastItems()).toEqual([]);
  });

  test("多条通知并存时悬停互不干扰，且手动关闭或超上限淘汰时正确清理计时器", () => {
    const clock = createFakeClock();
    resetToastStoreForTest(clock.scheduler);

    const firstId = toast.info("第一条通知");
    const secondId = toast.ok("第二条通知");
    setToastHovered(firstId, true);

    clock.advanceBy(2000);
    // 第二条按期消失，第一条因悬停保留
    expect(getToastItems().map((item) => item.id)).toEqual([firstId]);

    // 悬停中的通知被新通知挤出上限时应清理干净
    const extraIds: string[] = [];
    for (let i = 0; i < MAX_VISIBLE_TOASTS; i++) {
      extraIds.push(toast.info(`新通知 ${i + 1}`));
    }
    expect(getToastItems().map((item) => item.id)).not.toContain(firstId);
    // 对已淘汰的 id 触发移出不应抛错或误伤其他通知
    setToastHovered(firstId, false);
    expect(getToastItems()).toHaveLength(MAX_VISIBLE_TOASTS);

    // 手动关闭一条通知会清理其对应定时器
    const manualId = extraIds[0];
    dismissToast(manualId);
    expect(clock.pendingCount()).toBe(MAX_VISIBLE_TOASTS - 1);
  });
});
