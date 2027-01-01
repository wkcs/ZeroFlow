import { expect, test } from "bun:test";
import { shouldRefreshBundlePlugins } from "../src/views/PluginsView";

for (const status of ["permission_approval_required", "cargo_build_confirmation_required"] as const) {
  test(`${status} 等待确认时同步失败项可能留下的部分变更`, () => {
    expect(shouldRefreshBundlePlugins({
      requires_confirmation: true,
      plugin_results: [{ status: "failed" }, { status }],
    })).toBe(true);
  });

  test(`${status} 等待确认时立即同步已应用项，关闭弹窗不会留下旧状态`, () => {
    expect(shouldRefreshBundlePlugins({
      requires_confirmation: true,
      plugin_results: [{ status }, { status: "applied" }],
    })).toBe(true);
    expect(shouldRefreshBundlePlugins({
      requires_confirmation: true,
      plugin_results: [{ status }],
    })).toBe(false);
  });
}

test("审批已结束时保留原有刷新行为", () => {
  expect(shouldRefreshBundlePlugins({
    requires_confirmation: false,
    plugin_results: [{ status: "failed" }],
  })).toBe(true);
});
