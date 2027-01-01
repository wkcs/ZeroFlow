import { describe, expect, test } from "bun:test";
import {
  formatReasoningEffortLabel,
  isSameBrandAsRuntime,
  resolveModelBrand,
  resolveNodeEffectiveRuntime,
  resolveRuntimeBrand,
} from "../src/utils/runtimeDisplay";
import type { RuntimeView } from "../src/types";

const MOCK_RUNTIMES: RuntimeView[] = [
  {
    runtime_id: "claude-code",
    display_name: "Claude Code",
    adapter_id: "claude",
    enabled: true,
    status: "ready",
    binary_path: null,
    default_model: "claude-sonnet-4-6",
    default_reasoning_effort: "high",
    extra_args: [],
    env: {},
    scan: null,
  },
  {
    runtime_id: "opencode",
    display_name: "OpenCode",
    adapter_id: "opencode",
    enabled: true,
    status: "ready",
    binary_path: null,
    default_model: "deepseek-r1",
    default_reasoning_effort: "medium",
    extra_args: [],
    env: {},
    scan: null,
  },
];

describe("formatReasoningEffortLabel", () => {
  test("全部思考等级统一映射为规范英文，无中文输出", () => {
    expect(formatReasoningEffortLabel("minimal")).toBe("Minimal");
    expect(formatReasoningEffortLabel("none")).toBe("None");
    expect(formatReasoningEffortLabel("off")).toBe("Off");
    expect(formatReasoningEffortLabel("low")).toBe("Low");
    expect(formatReasoningEffortLabel("medium")).toBe("Medium");
    expect(formatReasoningEffortLabel("med")).toBe("Medium");
    expect(formatReasoningEffortLabel("high")).toBe("High");
    expect(formatReasoningEffortLabel("xhigh")).toBe("XHigh");
    expect(formatReasoningEffortLabel("extra_high")).toBe("XHigh");
    expect(formatReasoningEffortLabel("extra-high")).toBe("XHigh");
    expect(formatReasoningEffortLabel("max")).toBe("Max");
    expect(formatReasoningEffortLabel("ultra")).toBe("Ultra");
    expect(formatReasoningEffortLabel("  HIGH  ")).toBe("High");
  });

  test("空值返回 fallback，未知值保留原文去空格", () => {
    expect(formatReasoningEffortLabel("")).toBe("");
    expect(formatReasoningEffortLabel(null)).toBe("");
    expect(formatReasoningEffortLabel(undefined, "Default")).toBe("Default");
    expect(formatReasoningEffortLabel("   ", "Default")).toBe("Default");
    expect(formatReasoningEffortLabel("custom_tier")).toBe("custom_tier");
  });
});

describe("resolveModelBrand", () => {
  test("根据模型 ID 或名称准确匹配主流模型品牌", () => {
    expect(resolveModelBrand("claude-sonnet-4-6")).toBe("claude");
    expect(resolveModelBrand("anthropic/claude-opus-4-6")).toBe("claude");
    expect(resolveModelBrand("us.anthropic.claude-haiku-4-5")).toBe("claude");
    expect(resolveModelBrand("fable")).toBe("claude");
    expect(resolveModelBrand("fable-5")).toBe("claude");
    expect(resolveModelBrand("claude-fable-5-1")).toBe("claude");
    expect(resolveModelBrand("custom-proxy", "Fable 5.2")).toBe("claude");
    expect(resolveModelBrand('["anthropic","fable"]')).toBe("claude");
    expect(resolveModelBrand("mythos-5")).toBe("claude");
    expect(resolveModelBrand("claude-mythos-5-2")).toBe("claude");
    expect(resolveModelBrand("gpt-5-codex")).toBe("openai");
    expect(resolveModelBrand("gpt-4o-mini")).toBe("openai");
    expect(resolveModelBrand("o3-mini")).toBe("openai");
    expect(resolveModelBrand("openai/o4-mini")).toBe("openai");
    expect(resolveModelBrand("o1")).toBe("openai");
    expect(resolveModelBrand("gemini-2.5-pro")).toBe("gemini");
    expect(resolveModelBrand("google/gemini-3-flash")).toBe("gemini");
    expect(resolveModelBrand("deepseek-r1")).toBe("deepseek");
    expect(resolveModelBrand("openrouter/deepseek/deepseek-v3.2")).toBe("deepseek");
    expect(resolveModelBrand("grok-4-fast-reasoning")).toBe("grok");
    expect(resolveModelBrand("qwen3-coder-480b-a35b-instruct")).toBe("qwen");
    expect(resolveModelBrand("qwq-32b")).toBe("qwen");
    expect(resolveModelBrand("glm-4.7")).toBe("glm");
    expect(resolveModelBrand("z-ai/glm-5")).toBe("glm");
    expect(resolveModelBrand("zai-4.5")).toBe("glm");
    expect(resolveModelBrand("kimi-k2.5")).toBe("kimi");
    expect(resolveModelBrand("moonshot-v1-128k")).toBe("kimi");
    expect(resolveModelBrand("minimax-m2.5")).toBe("minimax");
    expect(resolveModelBrand("meta-llama/llama-3.3-70b")).toBe("llama");
    expect(resolveModelBrand("codestral-latest")).toBe("mistral");
    expect(resolveModelBrand("hunyuan-turbos")).toBe("hunyuan");
    expect(resolveModelBrand("hy-2.0-think")).toBe("hunyuan");
    expect(resolveModelBrand("HY-1.8B")).toBe("hunyuan");
    expect(resolveModelBrand("hy-turbo")).toBe("hunyuan");
    expect(resolveModelBrand("hy2.0")).toBe("hunyuan");
    expect(resolveModelBrand("tencent/hy-2.0-instruct")).toBe("hunyuan");
    expect(resolveModelBrand("proxy", "腾讯Hy")).toBe("hunyuan");
    expect(resolveModelBrand('["codebuddy","hy-2.0"]')).toBe("hunyuan");
    expect(resolveModelBrand("mimo-v2-flash")).toBe("mimo");
    expect(resolveModelBrand("mimo-7b-rl")).toBe("mimo");
    expect(resolveModelBrand("xiaomi/mimo-vl-7b")).toBe("mimo");
    expect(resolveModelBrand("proxy", "小米MiMo")).toBe("mimo");
    expect(resolveModelBrand('["xiaomi","mimo-v2-pro"]')).toBe("mimo");
    expect(resolveModelBrand("doubao-seed-1.6")).toBe("doubao");
    expect(resolveModelBrand("step-2-16k")).toBe("stepfun");
    expect(resolveModelBrand("gemma-3-27b")).toBe("gemma");
    expect(resolveModelBrand("yi-lightning")).toBe("yi");
    expect(resolveModelBrand("command-r-plus")).toBe("cohere");
    expect(resolveModelBrand("amazon.nova-pro-v1")).toBe("nova");
    expect(resolveModelBrand("sonar-pro")).toBe("perplexity");
    expect(resolveModelBrand("baichuan4-turbo")).toBe("baichuan");
    expect(resolveModelBrand("ernie-4.5-turbo")).toBe("wenxin");
    expect(resolveModelBrand("spark-max")).toBe("spark");
  });

  test("路径前缀存在路由商时优先按最终模型短名匹配品牌", () => {
    expect(resolveModelBrand("google-vertex/claude-sonnet-4-6")).toBe("claude");
    expect(resolveModelBrand("bedrock/deepseek-r1")).toBe("deepseek");
    expect(resolveModelBrand("custom-proxy", "Claude Opus 4.6")).toBe("claude");
  });

  test("未匹配到已知模型品牌或疑似误撞子串时严格返回 null", () => {
    expect(resolveModelBrand("")).toBeNull();
    expect(resolveModelBrand(null, null)).toBeNull();
    expect(resolveModelBrand("my-custom-finetune")).toBeNull();
    expect(resolveModelBrand("proto3-engine")).toBeNull();
    expect(resolveModelBrand("foo1-bar")).toBeNull();
    expect(resolveModelBrand("v04-test")).toBeNull();
    expect(resolveModelBrand("internal-llm-v2")).toBeNull();
    expect(resolveModelBrand("hybrid-llm")).toBeNull();
    expect(resolveModelBrand("hyper-7b")).toBeNull();
    expect(resolveModelBrand("hydra-v2")).toBeNull();
    expect(resolveModelBrand("why-model")).toBeNull();
    expect(resolveModelBrand("mimosa-7b")).toBeNull();
    expect(resolveModelBrand("affable-7b")).toBeNull();
    expect(resolveModelBrand("fabled-model")).toBeNull();
  });
});

describe("resolveRuntimeBrand & isSameBrandAsRuntime", () => {
  test("准确识别常见运行时品牌并在同品牌时去重", () => {
    expect(resolveRuntimeBrand("claude-code")).toBe("claude");
    expect(resolveRuntimeBrand("codex")).toBe("codex");
    expect(resolveRuntimeBrand("agy")).toBe("agy");
    expect(resolveRuntimeBrand("antigravity")).toBe("agy");
    expect(resolveRuntimeBrand("gemini")).toBe("gemini");
    expect(resolveRuntimeBrand("copilot")).toBe("copilot");
    expect(resolveRuntimeBrand("dsh")).toBe("dsh");
    expect(resolveRuntimeBrand("custom-cli")).toBeNull();

    expect(isSameBrandAsRuntime("claude-code", "claude-sonnet-4-6")).toBe(true);
    expect(isSameBrandAsRuntime("codex", "gpt-5-codex")).toBe(true);
    expect(isSameBrandAsRuntime("dsh", "deepseek-r1")).toBe(true);
    expect(isSameBrandAsRuntime("grok-build", "grok-4")).toBe(true);
    expect(isSameBrandAsRuntime("gemini", "gemini-2.5-pro")).toBe(true);
    // 跨模型宿主运行时不与模型品牌去重
    expect(isSameBrandAsRuntime("agy", "claude-sonnet-4-6")).toBe(false);
    expect(isSameBrandAsRuntime("agy", "gemini-2.5-pro")).toBe(false);
    expect(isSameBrandAsRuntime("opencode", "deepseek-r1")).toBe(false);
  });
});

describe("resolveNodeEffectiveRuntime", () => {
  test("按 node > spec > agent > shared > session 优先级解析并过滤 default", () => {
    expect(
      resolveNodeEffectiveRuntime({
        nodeRuntime: "opencode",
        agentRuntime: "claude-code",
        runtimeConfigs: MOCK_RUNTIMES,
      })
    ).toEqual({
      runtimeId: "opencode",
      displayName: "OpenCode",
      isFollow: false,
    });

    expect(
      resolveNodeEffectiveRuntime({
        nodeRuntime: "default",
        agentRuntime: "claude-code",
        runtimeConfigs: MOCK_RUNTIMES,
      })
    ).toEqual({
      runtimeId: "claude-code",
      displayName: "Claude Code",
      isFollow: false,
    });

    expect(
      resolveNodeEffectiveRuntime({
        nodeRuntime: null,
        agentRuntime: null,
        sharedRuntime: null,
        sessionRuntime: "default",
        runtimeConfigs: MOCK_RUNTIMES,
      })
    ).toEqual({
      runtimeId: null,
      displayName: "跟随会话",
      isFollow: true,
    });
  });
});
