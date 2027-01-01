import { describe, expect, test } from "bun:test";
import {
  clearModalStackForTest,
  isTopModal,
  registerModal,
} from "../src/components/ui/modalStack";

describe("modalStack", () => {
  test("多层弹窗按后进先出判定顶层，关闭顶层后自动恢复下一层为顶层", () => {
    clearModalStackForTest();
    const settingsId = Symbol("settings");
    const confirmId = Symbol("confirm");

    const unregisterSettings = registerModal(settingsId);
    expect(isTopModal(settingsId)).toBe(true);

    const unregisterConfirm = registerModal(confirmId);
    expect(isTopModal(settingsId)).toBe(false);
    expect(isTopModal(confirmId)).toBe(true);

    unregisterConfirm();
    expect(isTopModal(settingsId)).toBe(true);
    expect(isTopModal(confirmId)).toBe(false);

    unregisterSettings();
    expect(isTopModal(settingsId)).toBe(false);
  });

  test("重复注册同一弹窗会将其提升至栈顶且不会重复占位", () => {
    clearModalStackForTest();
    const firstId = Symbol("first");
    const secondId = Symbol("second");

    const unregisterFirst = registerModal(firstId);
    const unregisterSecond = registerModal(secondId);
    expect(isTopModal(secondId)).toBe(true);

    // 重复注册 firstId 将其提升到栈顶
    const unregisterFirstAgain = registerModal(firstId);
    expect(isTopModal(firstId)).toBe(true);

    unregisterFirstAgain();
    expect(isTopModal(secondId)).toBe(true);

    unregisterSecond();
    unregisterFirst();
    expect(isTopModal(firstId)).toBe(false);
    expect(isTopModal(secondId)).toBe(false);
  });
});
