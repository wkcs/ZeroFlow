import { describe, expect, test } from "bun:test";
import {
  createThrottleScheduler,
  isElementNearBottom,
  selectThinkingRenderMode,
  sliceStreamingTail,
  STATIC_THINKING_TRUNCATE_THRESHOLD,
  STREAM_THINKING_PLAIN_THRESHOLD,
  STREAM_THINKING_THROTTLE_MS,
  type ThrottleClock,
} from "../src/utils/thinkingRender";

/** 确定性假时钟：零 `sleep` 墙钟依赖，精确推进时间并触发到期定时任务。 */
function createFakeClock(initialMs = 0) {
  let currentMs = initialMs;
  let nextHandle = 1;
  const timers = new Map<number, { fireAt: number; fn: () => void }>();

  const clock: ThrottleClock = {
    now: () => currentMs,
    setTimeout: (fn, delayMs) => {
      const handle = nextHandle++;
      timers.set(handle, {
        fireAt: currentMs + Math.max(0, delayMs),
        fn,
      });
      return handle;
    },
    clearTimeout: (handle) => {
      if (typeof handle === "number") {
        timers.delete(handle);
      }
    },
  };

  const advance = (deltaMs: number) => {
    const targetMs = currentMs + Math.max(0, deltaMs);
    while (true) {
      let nextEntry: [number, { fireAt: number; fn: () => void }] | null = null;
      for (const entry of timers.entries()) {
        if (entry[1].fireAt <= targetMs) {
          if (!nextEntry || entry[1].fireAt < nextEntry[1].fireAt) {
            nextEntry = entry;
          }
        }
      }
      if (!nextEntry) break;
      const [id, task] = nextEntry;
      timers.delete(id);
      currentMs = task.fireAt;
      task.fn();
    }
    currentMs = targetMs;
  };

  return {
    clock,
    advance,
    pendingCount: () => timers.size,
  };
}

describe("thinkingRender 常量与模式选择", () => {
  test("导出约定阈值常量", () => {
    expect(STREAM_THINKING_PLAIN_THRESHOLD).toBe(8000);
    expect(STATIC_THINKING_TRUNCATE_THRESHOLD).toBe(20000);
    expect(STREAM_THINKING_THROTTLE_MS).toBe(120);
  });

  test("流式态 <= 8000 字保持 markdown，超过 8000 字切换 plain-tail 有界尾部", () => {
    const exactBoundary = "a".repeat(STREAM_THINKING_PLAIN_THRESHOLD);
    const resBoundary = selectThinkingRenderMode(exactBoundary, true, false);
    expect(resBoundary.mode).toBe("markdown");
    expect(resBoundary.displayText).toBe(exactBoundary);
    expect(resBoundary.hasMore).toBe(false);
    expect(resBoundary.hiddenChars).toBe(0);

    const longStreaming = `${"prefix-line\n".repeat(1200)}FINAL_TAIL_MARKER`;
    expect(longStreaming.length).toBeGreaterThan(STREAM_THINKING_PLAIN_THRESHOLD);
    const resLong = selectThinkingRenderMode(longStreaming, true, false);
    expect(resLong.mode).toBe("plain-tail");
    expect(resLong.hasMore).toBe(true);
    expect(resLong.displayText.length).toBeLessThanOrEqual(STREAM_THINKING_PLAIN_THRESHOLD);
    expect(resLong.displayText.endsWith("FINAL_TAIL_MARKER")).toBe(true);
    expect(resLong.hiddenChars).toBe(longStreaming.length - resLong.displayText.length);
  });

  test("非流式态超过 20000 字默认 markdown-truncated，展开完整后切回 markdown-full", () => {
    const normalStatic = "推理结论：".repeat(500);
    const resNormal = selectThinkingRenderMode(normalStatic, false, false);
    expect(resNormal.mode).toBe("markdown-full");
    expect(resNormal.displayText).toBe(normalStatic);
    expect(resNormal.hasMore).toBe(false);
    expect(resNormal.hiddenChars).toBe(0);

    const longStatic = `${"段落内容测试行\n".repeat(3500)}END_OF_STATIC`;
    expect(longStatic.length).toBeGreaterThan(STATIC_THINKING_TRUNCATE_THRESHOLD);

    const resTruncated = selectThinkingRenderMode(longStatic, false, false);
    expect(resTruncated.mode).toBe("markdown-truncated");
    expect(resTruncated.hasMore).toBe(true);
    expect(resTruncated.displayText.length).toBeLessThanOrEqual(STATIC_THINKING_TRUNCATE_THRESHOLD);
    expect(resTruncated.hiddenChars).toBe(longStatic.length - resTruncated.displayText.length);

    const resExpanded = selectThinkingRenderMode(longStatic, false, true);
    expect(resExpanded.mode).toBe("markdown-full");
    expect(resExpanded.displayText).toBe(longStatic);
    expect(resExpanded.hasMore).toBe(false);
    expect(resExpanded.hiddenChars).toBe(0);
  });
});

describe("sliceStreamingTail", () => {
  test("短文本原样返回，超长文本保持有界尾部且不切裂 UTF-16 代理对", () => {
    expect(sliceStreamingTail("hello", 10)).toBe("hello");
    expect(sliceStreamingTail("hello", 0)).toBe("");

    // 使用辅助平面字符（UTF-16 长度 2）构造边界，确保不会产生孤立低代理码元
    const pair = "\u{1F4D6}";
    const content = pair.repeat(50);
    const sliced = sliceStreamingTail(content, 11);
    expect(sliced.length).toBeLessThanOrEqual(11);
    expect(sliced.endsWith(pair)).toBe(true);
    const firstCode = sliced.charCodeAt(0);
    expect(firstCode >= 0xdc00 && firstCode <= 0xdfff).toBe(false);
  });

  test("窗口前缘附近存在换行符时对齐到完整行首", () => {
    const content = "0123456789\nline-two-content\nline-three-tail";
    const sliced = sliceStreamingTail(content, 36);
    expect(sliced).toBe("line-two-content\nline-three-tail");
    expect(sliced.length).toBeLessThanOrEqual(36);
  });
});

describe("createThrottleScheduler（确定性假时钟，零 sleep）", () => {
  test("高频流式输入合并中间帧并保证末帧在 120ms 窗口到期后必达", () => {
    const fake = createFakeClock(1000);
    const emitted: string[] = [];
    const scheduler = createThrottleScheduler<string>(
      STREAM_THINKING_THROTTLE_MS,
      (val) => emitted.push(val),
      fake.clock
    );

    // 首帧立即发射
    scheduler.push("chunk-1");
    expect(emitted).toEqual(["chunk-1"]);

    // 120ms 窗口内连续推送多帧，期间不重复发射
    fake.advance(20);
    scheduler.push("chunk-2");
    fake.advance(30);
    scheduler.push("chunk-3");
    fake.advance(40);
    scheduler.push("chunk-final");
    expect(emitted).toEqual(["chunk-1"]);
    expect(fake.pendingCount()).toBe(1);

    // 再推进 29ms（总计 119ms）仍未到期
    fake.advance(29);
    expect(emitted).toEqual(["chunk-1"]);

    // 到达 120ms 时末帧必达，中间帧已合并
    fake.advance(1);
    expect(emitted).toEqual(["chunk-1", "chunk-final"]);
    expect(scheduler.getLastEmitted()).toBe("chunk-final");
    expect(fake.pendingCount()).toBe(0);

    // 经过足够空闲时间后下一帧直接发射
    fake.advance(200);
    scheduler.push("chunk-next");
    expect(emitted).toEqual(["chunk-1", "chunk-final", "chunk-next"]);
  });

  test("flush 立即提交待发末帧，cancel 丢弃挂起任务", () => {
    const fake = createFakeClock(500);
    const emitted: string[] = [];
    const scheduler = createThrottleScheduler<string>(
      120,
      (val) => emitted.push(val),
      fake.clock
    );

    scheduler.push("a");
    fake.advance(10);
    scheduler.push("b");
    scheduler.flush();
    expect(emitted).toEqual(["a", "b"]);
    expect(fake.pendingCount()).toBe(0);

    fake.advance(10);
    scheduler.push("c");
    scheduler.cancel();
    fake.advance(500);
    expect(emitted).toEqual(["a", "b"]);
  });

  test("空闲期重复推送完全相同值不触发多余定时器或重复发射", () => {
    const fake = createFakeClock(0);
    const emitted: string[] = [];
    const scheduler = createThrottleScheduler<string>(120, (v) => emitted.push(v), fake.clock);

    scheduler.push("same");
    scheduler.push("same");
    expect(emitted).toEqual(["same"]);
    expect(fake.pendingCount()).toBe(0);
  });
});

describe("isElementNearBottom", () => {
  test("仅贴底容差范围内返回 true，用户上滚立即返回 false", () => {
    expect(isElementNearBottom(640, 360, 1000)).toBe(true);
    expect(isElementNearBottom(600, 360, 1000)).toBe(true);
    expect(isElementNearBottom(591, 360, 1000)).toBe(false);
    expect(isElementNearBottom(0, 360, 1000)).toBe(false);
  });
});
