import { describe, expect, test } from "bun:test";
import {
  SYNTHETIC_CONTEXT_OPTION_ID,
  SYNTHETIC_SPEED_OPTION_ID,
  canonicalEffortLabel,
  canonicalModelMemoryKey,
  effortRank,
  foldRuntimeModels,
  formatContextWindowLabel,
  resolveFoldedModelSelection,
  snapReasoningEffort,
  sortEffortsByRank,
  stripSyntheticExtraOptions,
} from "../src/utils/modelCatalogFold";
import type { ModelDescriptor } from "../src/types";

function makeModel(
  id: string,
  displayName: string,
  contextWindow: number,
  efforts: string[] = [],
  extra: Partial<ModelDescriptor> = {}
): ModelDescriptor {
  return {
    id,
    display_name: displayName,
    context_window: contextWindow,
    description: null,
    is_default: false,
    default_reasoning_effort: efforts[0] ?? null,
    supported_reasoning_efforts: efforts,
    options: [],
    ...extra,
  };
}

describe("modelCatalogFold 思考谱系与记忆键", () => {
  test("effortRank 完整覆盖 10 级有序谱系与别名，过滤 default/auto/未知项", () => {
    expect(effortRank("off")).toBe(0);
    expect(effortRank("none")).toBe(0);
    expect(effortRank("disabled")).toBe(0);
    expect(effortRank("0")).toBe(0);
    expect(effortRank("minimal")).toBe(1);
    expect(effortRank("min")).toBe(1);
    expect(effortRank("low")).toBe(2);
    expect(effortRank("low-medium")).toBe(3);
    expect(effortRank("medium_low")).toBe(3);
    expect(effortRank("medium")).toBe(4);
    expect(effortRank("med")).toBe(4);
    expect(effortRank("normal")).toBe(4);
    expect(effortRank("standard")).toBe(4);
    expect(effortRank("balanced")).toBe(4);
    expect(effortRank("medium-high")).toBe(5);
    expect(effortRank("high-medium")).toBe(5);
    expect(effortRank("high")).toBe(6);
    expect(effortRank("xhigh")).toBe(7);
    expect(effortRank("x-high")).toBe(7);
    expect(effortRank("extra_high")).toBe(7);
    expect(effortRank("very-high")).toBe(7);
    expect(effortRank("veryhigh")).toBe(7);
    expect(effortRank("extrahigh")).toBe(7);
    expect(effortRank("max")).toBe(8);
    expect(effortRank("maximum")).toBe(8);
    expect(effortRank("ultra")).toBe(9);
    expect(effortRank("ultrathink")).toBe(9);
    expect(effortRank("default")).toBeNull();
    expect(effortRank("auto")).toBeNull();
    expect(effortRank("unknown-tier")).toBeNull();
  });

  test("canonicalEffortLabel 与 sortEffortsByRank 严格按 10 级升序去重且保留未知项顺序", () => {
    expect(canonicalEffortLabel("extra_high")).toBe("XHigh");
    expect(canonicalEffortLabel("med")).toBe("Medium");
    expect(canonicalEffortLabel("ultrathink")).toBe("Ultra");
    expect(canonicalEffortLabel("default")).toBe("Default");
    expect(canonicalEffortLabel("custom-tier")).toBe("custom-tier");

    const sorted = sortEffortsByRank([
      "high",
      "custom-b",
      "low",
      "High",
      "custom-a",
      "xhigh",
      "off",
    ]);
    expect(sorted).toEqual(["off", "low", "high", "xhigh", "custom-b", "custom-a"]);
  });

  test("snapReasoningEffort 精确匹配优先，平局向下偏向吸附至较低档位", () => {
    const supported = ["low", "medium", "high", "max"];
    // xhigh(7) 距 high(6) 与 max(8) 等距，向下吸附至 high
    expect(snapReasoningEffort("xhigh", supported, "medium")).toBe("high");
    expect(snapReasoningEffort("extra_high", supported, "medium")).toBe("high");
    // 保留目标运行时原始大小写
    expect(snapReasoningEffort("high", ["Low", "High"], null)).toBe("High");
    // 无支持档位或 default/auto/null 返回 null
    expect(snapReasoningEffort("high", [], null)).toBeNull();
    expect(snapReasoningEffort("default", supported, "medium")).toBeNull();
    expect(snapReasoningEffort("auto", supported, "medium")).toBeNull();
    expect(snapReasoningEffort(null, supported, "medium")).toBeNull();
    // 未知字符串回退默认档
    expect(snapReasoningEffort("custom-weird", supported, "medium")).toBe("medium");
  });

  test("canonicalModelMemoryKey 剥离变体后缀并过滤浮动别名", () => {
    expect(canonicalModelMemoryKey("")).toBeNull();
    expect(canonicalModelMemoryKey("default")).toBeNull();
    expect(canonicalModelMemoryKey("Auto")).toBeNull();
    expect(canonicalModelMemoryKey("latest")).toBeNull();
    expect(canonicalModelMemoryKey("none")).toBeNull();
    expect(canonicalModelMemoryKey("claude-sonnet-4-6[1m]")).toBe("claude-sonnet-4-6");
    expect(canonicalModelMemoryKey("gemini-3-pro-thinking-high-fast")).toBe("gemini-3-pro");
    expect(canonicalModelMemoryKey("openai/gpt-5.4:xhigh")).toBe("openai/gpt-5.4");
    expect(canonicalModelMemoryKey("claude-opus-4-6-1m:fast")).toBe("claude-opus-4-6");
    expect(canonicalModelMemoryKey("ollama/llama3:8b")).toBe("ollama/llama3:8b");
  });
});

describe("modelCatalogFold 模型族折叠与还原", () => {
  test("折叠 [1m]、-thinking-*、-fast 与日期快照，孤立 [1m] 不折叠并准确还原真实 model_id", () => {
    const models: ModelDescriptor[] = [
      makeModel("claude-sonnet-4-6", "Claude Sonnet 4.6", 200_000, ["low", "medium", "high"]),
      makeModel("claude-sonnet-4-6[1m]", "Claude Sonnet 4.6 [1m]", 1_000_000, [
        "low",
        "medium",
        "high",
      ]),
      makeModel("claude-sonnet-4-6-20250514", "Claude Sonnet 4.6 (20250514)", 200_000, [
        "medium",
      ]),
      makeModel("agy-pro-thinking-low", "Agy Pro Low", 128_000, []),
      makeModel("agy-pro-thinking-high", "Agy Pro High", 128_000, []),
      makeModel("agy-pro-thinking-high-fast", "Agy Pro High Fast", 128_000, []),
      makeModel("solo-model[1m]", "Solo 1M", 1_000_000, []),
    ];

    const groups = foldRuntimeModels(models);
    expect(groups.length).toBe(3);

    const sonnet = groups.find((g) => g.baseId === "claude-sonnet-4-6")!;
    expect(sonnet.snapshots.length).toBe(1);
    expect(sonnet.snapshots[0].id).toBe("claude-sonnet-4-6-20250514");
    expect(sonnet.options.some((o) => o.id === SYNTHETIC_CONTEXT_OPTION_ID)).toBe(true);
    expect(
      resolveFoldedModelSelection(sonnet, "high", [
        { id: SYNTHETIC_CONTEXT_OPTION_ID, value: "1m" },
      ])
    ).toEqual({ modelId: "claude-sonnet-4-6[1m]", reasoningEffort: "high" });

    const agy = groups.find((g) => g.baseId === "agy-pro")!;
    expect(agy.supportedReasoningEfforts).toEqual(["low", "high"]);
    expect(agy.options.some((o) => o.id === SYNTHETIC_SPEED_OPTION_ID)).toBe(true);
    // 变体本身已固化思考后缀时不再重复下发 reasoningEffort
    expect(
      resolveFoldedModelSelection(agy, "high", [
        { id: SYNTHETIC_SPEED_OPTION_ID, value: "true" },
      ])
    ).toEqual({ modelId: "agy-pro-thinking-high-fast", reasoningEffort: null });

    // 孤立单条 [1m] 严禁折叠或改名
    const solo = groups.find((g) => g.primaryModelId === "solo-model[1m]")!;
    expect(solo.displayName).toBe("Solo 1M");
    expect(solo.options).toEqual([]);
  });

  test("无非日期基准模型时日期快照保持独立展示", () => {
    const groups = foldRuntimeModels([
      makeModel("orphan-model@20250514", "Orphan Snapshot", 128_000),
      makeModel("pair-model", "Pair Model", 128_000),
      makeModel("pair-model@20250514", "Pair Snapshot", 128_000),
    ]);
    expect(groups.length).toBe(2);
    expect(groups.find((g) => g.primaryModelId === "orphan-model@20250514")?.snapshots).toEqual(
      []
    );
    expect(groups.find((g) => g.primaryModelId === "pair-model")?.snapshots[0].id).toBe(
      "pair-model@20250514"
    );
  });

  test("存在原生 speed 选项时不生成合成 __zf_speed，还原固化思考变体时平局向下偏向", () => {
    const withNativeSpeed = foldRuntimeModels([
      makeModel("gpt-5", "GPT-5", 200_000, ["medium", "high"], {
        options: [
          {
            id: "service_tier",
            label: "Speed",
            kind: "select",
            role: "speed",
            choices: [{ value: "fast", label: "Fast" }],
          },
        ],
      }),
      makeModel("gpt-5-fast", "GPT-5 Fast", 200_000, ["medium", "high"]),
    ]);
    expect(withNativeSpeed.length).toBe(1);
    expect(withNativeSpeed[0].options.some((o) => o.id === SYNTHETIC_SPEED_OPTION_ID)).toBe(false);
    expect(withNativeSpeed[0].options.some((o) => o.id === "service_tier")).toBe(true);

    const tieGroups = foldRuntimeModels([
      makeModel("m-thinking-high", "M High", 128_000),
      makeModel("m-thinking-max", "M Max", 128_000),
    ]);
    expect(resolveFoldedModelSelection(tieGroups[0], "xhigh", [])).toEqual({
      modelId: "m-thinking-high",
      reasoningEffort: null,
    });
  });

  test("stripSyntheticExtraOptions 先 trim id 后剥离 __zf_ 前缀合成选项与空 id", () => {
    const out = stripSyntheticExtraOptions([
      { id: SYNTHETIC_CONTEXT_OPTION_ID, value: "1m" },
      { id: " __zf_context_tier", value: "1m" },
      { id: SYNTHETIC_SPEED_OPTION_ID, value: "true" },
      { id: "   ", value: "empty" },
      { id: " fast_mode ", value: "true" },
    ]);
    expect(out).toEqual([{ id: "fast_mode", value: "true" }]);
  });

  test("formatContextWindowLabel 准确格式化常见窗口并过滤零值与非法值", () => {
    expect(formatContextWindowLabel(0)).toBeNull();
    expect(formatContextWindowLabel(-100)).toBeNull();
    expect(formatContextWindowLabel(1_000_000)).toBe("1M");
    expect(formatContextWindowLabel(200_000)).toBe("200K");
    expect(formatContextWindowLabel(128_000)).toBe("128K");
    expect(formatContextWindowLabel(1_500_000)).toBe("1.5M");
  });
});
