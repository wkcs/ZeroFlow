import { describe, expect, test } from "bun:test";
import {
  MAX_DECLARATIVE_BLOCKS,
  MAX_DECLARATIVE_TEXT_LEN,
  PLUGIN_UI_CHANNEL,
  buildPluginAssetUrl,
  collectZfCssTokensSnapshot,
  isPluginIframeReadyHandshake,
  isSafeExternalHttpUrl,
  normalizeDeclarativeUiDocument,
  parsePluginIframeMessage,
} from "../src/components/plugins/pluginUiBridge";
import { sanitizeWorkflowDoc, type StudioWorkflowDoc } from "../src/components/studio/studioModel";
import { mockBackend } from "../src/preview/mockBackend";

describe("buildPluginAssetUrl", () => {
  test("macOS/Linux 与 Windows 正确构造跨平台插件资源 URL", () => {
    expect(buildPluginAssetUrl("my_plugin-1", "ui/dist/index.html", false)).toBe(
      "zf-plugin://localhost/my_plugin-1/ui/dist/index.html"
    );
    expect(buildPluginAssetUrl("my_plugin-1", "/ui/dist/index.html", false)).toBe(
      "zf-plugin://localhost/my_plugin-1/ui/dist/index.html"
    );
    expect(buildPluginAssetUrl("my_plugin-1", "ui/dist/index.html", true)).toBe(
      "http://zf-plugin.localhost/my_plugin-1/ui/dist/index.html"
    );
    // 合法百分号编码文件名（如字面百分号 %25）应正常放行
    expect(buildPluginAssetUrl("my_plugin-1", "ui/dist/100%25-ok.png", false)).toBe(
      "zf-plugin://localhost/my_plugin-1/ui/dist/100%25-ok.png"
    );
  });

  test("拒绝非法 pluginSlug", () => {
    expect(buildPluginAssetUrl("", "ui/index.html", false)).toBeNull();
    expect(buildPluginAssetUrl("BadUpper", "ui/index.html", false)).toBeNull();
    expect(buildPluginAssetUrl("a/b", "ui/index.html", false)).toBeNull();
    expect(buildPluginAssetUrl("../escape", "ui/index.html", false)).toBeNull();
    expect(buildPluginAssetUrl("a".repeat(257), "ui/index.html", false)).toBeNull();
  });

  test("拒绝路径穿越、反斜杠、控制字符与非 ui/ 目录入口", () => {
    const invalidPaths = [
      "package.json",
      "dist/index.html",
      "ui/",
      "ui//index.html",
      "ui/../package.json",
      "ui/./index.html",
      "ui/dist/../../secret.mjs",
      "ui/%2e%2e/secret.mjs",
      "ui/%2E%2E/secret.mjs",
      "ui/%252e%252e/secret.mjs",
      "ui/100%25-ok/%252e%252e/secret.mjs",
      "ui/100%25-ok/%252f/secret.mjs",
      "ui/100%25-ok/%255c/secret.mjs",
      "ui/dist%2findex.html",
      "ui\\dist\\index.html",
      "ui/index.html\n",
      "ui/index.html\0",
      "ui/index.html?x=1",
      "ui/index.html#top",
    ];
    for (const bad of invalidPaths) {
      expect(buildPluginAssetUrl("valid_plugin", bad, false)).toBeNull();
      expect(buildPluginAssetUrl("valid_plugin", bad, true)).toBeNull();
    }
  });
});

describe("isSafeExternalHttpUrl", () => {
  test("放行标准 https 与 http 外链", () => {
    expect(isSafeExternalHttpUrl("https://github.com/zeroflow/plugins?tab=readme#top")).toBe(true);
    expect(isSafeExternalHttpUrl("http://localhost:8080/health")).toBe(true);
  });

  test("拒绝所有非 HTTP(S) 协议与畸形/含控制字符 URL", () => {
    const unsafeUrls = [
      "",
      "   ",
      "javascript:alert(1)",
      "JAVASCRIPT:alert(1)",
      "file:///etc/passwd",
      "data:text/html,<script>alert(1)</script>",
      "tauri://localhost/index.html",
      "zf-plugin://localhost/demo/ui/index.html",
      "ftp://example.com/file.zip",
      "https://example.com/a\nb",
      "https://example.com/a\0b",
      "not-a-url",
    ];
    for (const url of unsafeUrls) {
      expect(isSafeExternalHttpUrl(url)).toBe(false);
    }
  });
});

describe("parsePluginIframeMessage", () => {
  const validNonce = "nonce-1234-abcd";

  test("正确 nonce 下放行全部白名单 RPC 类型", () => {
    expect(
      parsePluginIframeMessage(
        { channel: PLUGIN_UI_CHANNEL, type: "zf:ready", nonce: validNonce },
        validNonce
      )
    ).toEqual({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:ready",
      nonce: validNonce,
    });

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:action",
          nonce: validNonce,
          requestId: "req-1",
          actionId: "sync",
          payload: { force: true },
        },
        validNonce
      )
    ).toEqual({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:action",
      nonce: validNonce,
      requestId: "req-1",
      actionId: "sync",
      payload: { force: true },
    });

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:get-config",
          nonce: validNonce,
          requestId: "req-2",
        },
        validNonce
      )
    ).toEqual({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:get-config",
      nonce: validNonce,
      requestId: "req-2",
    });

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:open-external",
          nonce: validNonce,
          requestId: "req-3",
          url: "https://example.com/docs",
        },
        validNonce
      )
    ).toEqual({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:open-external",
      nonce: validNonce,
      requestId: "req-3",
      url: "https://example.com/docs",
    });

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:toast",
          nonce: validNonce,
          level: "ok",
          message: "同步完成",
        },
        validNonce
      )
    ).toEqual({
      channel: PLUGIN_UI_CHANNEL,
      type: "zf:toast",
      nonce: validNonce,
      level: "ok",
      message: "同步完成",
    });
  });

  test("拒绝错误 nonce、错误 channel、未知 type、非法外链与超长 toast", () => {
    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:action",
          nonce: "wrong-nonce",
          requestId: "req-1",
          actionId: "sync",
        },
        validNonce
      )
    ).toBeNull();

    expect(
      parsePluginIframeMessage(
        {
          channel: "other-channel",
          type: "zf:get-config",
          nonce: validNonce,
          requestId: "req-1",
        },
        validNonce
      )
    ).toBeNull();

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:eval",
          nonce: validNonce,
          requestId: "req-1",
        },
        validNonce
      )
    ).toBeNull();

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:action",
          nonce: validNonce,
          requestId: "",
          actionId: "sync",
        },
        validNonce
      )
    ).toBeNull();

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:open-external",
          nonce: validNonce,
          requestId: "req-4",
          url: "javascript:alert(1)",
        },
        validNonce
      )
    ).toBeNull();

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:toast",
          nonce: validNonce,
          level: "info",
          message: "x".repeat(241),
        },
        validNonce
      )
    ).toBeNull();

    expect(
      parsePluginIframeMessage(
        {
          channel: PLUGIN_UI_CHANNEL,
          type: "zf:toast",
          nonce: validNonce,
          level: "fatal",
          message: "非法级别",
        },
        validNonce
      )
    ).toBeNull();
  });

  test("isPluginIframeReadyHandshake 仅识别合法频道的 zf:ready 握手消息", () => {
    expect(isPluginIframeReadyHandshake({ channel: PLUGIN_UI_CHANNEL, type: "zf:ready" })).toBe(
      true
    );
    expect(isPluginIframeReadyHandshake({ channel: PLUGIN_UI_CHANNEL, type: "zf:action" })).toBe(
      false
    );
    expect(isPluginIframeReadyHandshake({ channel: "wrong", type: "zf:ready" })).toBe(false);
    expect(isPluginIframeReadyHandshake(null)).toBe(false);
  });
});

describe("normalizeDeclarativeUiDocument", () => {
  test("完整解析受控全类型 blocks 并跳过未知类型", () => {
    const doc = normalizeDeclarativeUiDocument({
      title: "PR 洞察",
      subtitle: "自动同步状态",
      badge: { text: "已就绪", tone: "ok" },
      summary: "当前工作区变更概览",
      blocks: [
        { type: "text", content: "正文说明", muted: true },
        { type: "notice", tone: "warn", content: "存在 1 项待核对风险" },
        {
          type: "badges",
          items: [
            { label: "main", tone: "info", mono: true },
            { label: "", tone: "ok" },
          ],
        },
        {
          type: "kv",
          title: "环境信息",
          items: [{ label: "基线分支", value: "main", mono: true }],
        },
        {
          type: "metrics",
          items: [{ label: "变更文件", value: 12, hint: "较上次 +2", tone: "ok" }],
        },
        {
          type: "list",
          title: "检查项",
          items: [
            {
              id: "chk-1",
              title: "类型检查",
              subtitle: "0 错误",
              badge: "通过",
              badge_tone: "ok",
              action_id: "rerun",
              action_label: "重跑",
              payload: { id: "chk-1" },
            },
          ],
        },
        {
          type: "actions",
          items: [
            { action_id: "sync", label: "立即同步", variant: "primary", payload: { now: 1 } },
            { action_id: "reset", label: "重置", variant: "unknown-variant" },
          ],
        },
        { type: "raw_html", html: "<script>alert(1)</script>" },
      ],
    });

    expect(doc).not.toBeNull();
    expect(doc?.title).toBe("PR 洞察");
    expect(doc?.badge).toEqual({ text: "已就绪", tone: "ok" });
    expect(doc?.blocks.length).toBe(7);
    expect(doc?.blocks[0]).toEqual({ type: "text", content: "正文说明", muted: true });
    expect(doc?.blocks[1]).toEqual({ type: "notice", tone: "warn", content: "存在 1 项待核对风险" });
    expect(doc?.blocks[2]).toEqual({
      type: "badges",
      items: [{ label: "main", tone: "info", mono: true }],
    });
    expect(doc?.blocks[4]).toEqual({
      type: "metrics",
      items: [{ label: "变更文件", value: "12", hint: "较上次 +2", tone: "ok" }],
    });
    expect(doc?.blocks[6]).toEqual({
      type: "actions",
      items: [
        { action_id: "sync", label: "立即同步", variant: "primary", payload: { now: 1 } },
        { action_id: "reset", label: "重置", variant: "secondary", payload: undefined },
      ],
    });
  });

  test("支持状态栏简写形态并拒绝非对象输入", () => {
    expect(normalizeDeclarativeUiDocument(null)).toBeNull();
    expect(normalizeDeclarativeUiDocument("hello")).toBeNull();
    expect(normalizeDeclarativeUiDocument([])).toBeNull();

    const statusDoc = normalizeDeclarativeUiDocument({
      label: "PR 检查",
      value: "3 次同步",
      tone: "ok",
      tooltip: "点击立即刷新 PR 检查计数",
      action_id: "sync",
    });

    expect(statusDoc?.statusItem).toEqual({
      label: "PR 检查",
      value: "3 次同步",
      tone: "ok",
      tooltip: "点击立即刷新 PR 检查计数",
      action_id: "sync",
      payload: undefined,
    });
  });

  test("对超大 blocks 数量与超长文本进行防御性截断", () => {
    const hugeBlocks = Array.from({ length: MAX_DECLARATIVE_BLOCKS + 20 }, (_, i) => ({
      type: "text",
      content: i === 0 ? "A".repeat(MAX_DECLARATIVE_TEXT_LEN + 500) : `第 ${i} 段`,
    }));

    const doc = normalizeDeclarativeUiDocument({
      title: "压力测试",
      blocks: hugeBlocks,
    });

    expect(doc?.blocks.length).toBe(MAX_DECLARATIVE_BLOCKS);
    const first = doc?.blocks[0];
    expect(first?.type).toBe("text");
    if (first?.type === "text") {
      expect(first.content.length).toBeLessThanOrEqual(MAX_DECLARATIVE_TEXT_LEN);
      expect(first.content.endsWith("…")).toBe(true);
    }
  });
});

describe("collectZfCssTokensSnapshot", () => {
  test("在无 DOM 的纯测试运行时安全返回空对象且不引入硬编码色值", () => {
    expect(collectZfCssTokensSnapshot(null)).toEqual({});
  });

  test("在存在 window.getComputedStyle 时仅提取非空 --zf-* 令牌快照", () => {
    const prevWindow = (globalThis as { window?: unknown }).window;
    try {
      const fakeValues: Record<string, string> = {
        "--zf-bg-app": " #0f0f10 ",
        "--zf-text-primary": "#ededed",
        "--zf-border-subtle": "   ",
        "--zf-accent": "#ededed",
      };
      (globalThis as { window?: unknown }).window = {
        getComputedStyle: () => ({
          getPropertyValue: (name: string) => fakeValues[name] ?? "",
        }),
      };
      const snap = collectZfCssTokensSnapshot({} as HTMLElement);
      expect(snap["--zf-bg-app"]).toBe("#0f0f10");
      expect(snap["--zf-text-primary"]).toBe("#ededed");
      expect(snap["--zf-accent"]).toBe("#ededed");
      expect("--zf-border-subtle" in snap).toBe(false);
    } finally {
      if (prevWindow === undefined) {
        delete (globalThis as { window?: unknown }).window;
      } else {
        (globalThis as { window?: unknown }).window = prevWindow;
      }
    }
  });
});

describe("mockBackend 插件 UI 插槽联动与生命周期", () => {
  test("支持渲染、动作计数器递增以及卸载/重新加载插件时插槽同步消失与恢复", async () => {
    const initialSlots = await mockBackend.listPluginUiSlots();
    expect(initialSlots.some((s) => s.kind === "sidebar")).toBe(true);
    expect(initialSlots.some((s) => s.kind === "statusbar-item")).toBe(true);

    const beforeStatus = normalizeDeclarativeUiDocument(
      await mockBackend.renderPluginDeclarativeUi({
        plugin_name: "zf.ext.pr-summary",
        slot_id: "pr-status",
      })
    );
    expect(beforeStatus?.statusItem?.label).toBe("PR 检查");

    const actionRes = await mockBackend.invokePluginUiAction({
      plugin_name: "zf.ext.pr-summary",
      slot_id: "pr-status",
      action_id: "sync",
    });
    expect((actionRes.result as { syncCount?: number }).syncCount).toBeGreaterThanOrEqual(2);

    const afterStatus = normalizeDeclarativeUiDocument(
      await mockBackend.renderPluginDeclarativeUi({
        plugin_name: "zf.ext.pr-summary",
        slot_id: "pr-status",
      })
    );
    expect(afterStatus?.statusItem?.value).not.toBe(beforeStatus?.statusItem?.value);

    // 卸载示例插件后插槽同步消失
    await mockBackend.unloadPlugin("zf.ext.pr-summary");
    const unloadedSlots = await mockBackend.listPluginUiSlots();
    expect(unloadedSlots.filter((s) => s.plugin_name === "zf.ext.pr-summary")).toEqual([]);

    // 恢复加载以保持 mockBackend 单例状态整洁
    await mockBackend.loadPlugin("zf.ext.pr-summary");
    const reloadedSlots = await mockBackend.listPluginUiSlots();
    expect(reloadedSlots.some((s) => s.plugin_name === "zf.ext.pr-summary")).toBe(true);
  });
});

describe("studioModel 插件节点字段无损保留", () => {
  test("sanitizeWorkflowDoc 完整保留 plugin_node_type 与 plugin_node_input", () => {
    const doc: StudioWorkflowDoc = {
      schema: "zeroflow/v1",
      id: "demo-plugin-node",
      name: "插件节点演示",
      version: "1.0.0",
      orchestrator: { agent: "orchestrator" },
      nodes: [
        { id: "start", order: 0, name: "开始", kind: "start" },
        {
          id: "pr-gate",
          order: 1,
          name: "PR 门禁",
          kind: "task",
          agent: "worker",
          plugin_node_type: "plugin:pr-summary-gate",
          plugin_node_input: { base_branch: "main", strict: true },
        },
        { id: "end", order: 2, name: "结束", kind: "end" },
      ],
    };
    const { doc: sanitized } = sanitizeWorkflowDoc(doc);
    const taskNode = sanitized.nodes.find((n) => n.id === "pr-gate");
    expect(taskNode?.plugin_node_type).toBe("plugin:pr-summary-gate");
    expect(taskNode?.plugin_node_input).toEqual({ base_branch: "main", strict: true });
  });
});
