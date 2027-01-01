import { describe, expect, test } from "bun:test";
import {
  filterSettingsSections,
  type SettingsSectionMeta,
} from "../src/utils/settingsFilter";

const ITEMS: SettingsSectionMeta[] = [
  {
    id: "appearance",
    label: "外观与主题",
    group: "常规",
    keywords: "theme dark light language density 主题 语言 密度",
  },
  {
    id: "runtimes",
    label: "运行时",
    group: "引擎",
    keywords: "runtime codex claude model cli 模型 扫描",
  },
  {
    id: "prompts",
    label: "系统提示词",
    group: "引擎",
    keywords: "prompt template override 提示词",
  },
  {
    id: "channels",
    label: "IM 通道与配对",
    group: "集成",
    keywords: "feishu dingtalk slack webhook 飞书 钉钉 通道",
  },
  {
    id: "extensions",
    label: "系统扩展",
    group: "集成",
    keywords: "plugin bundle mcp wasm 插件 组合包",
  },
];

describe("filterSettingsSections", () => {
  test("空搜索返回全部分类", () => {
    expect(filterSettingsSections(ITEMS, "").map((i) => i.id)).toEqual([
      "appearance",
      "runtimes",
      "prompts",
      "channels",
      "extensions",
    ]);
  });

  test("支持中文与英文关键词大小写不敏感匹配", () => {
    expect(filterSettingsSections(ITEMS, "飞书").map((i) => i.id)).toEqual(["channels"]);
    expect(filterSettingsSections(ITEMS, "CODEX").map((i) => i.id)).toEqual(["runtimes"]);
    expect(filterSettingsSections(ITEMS, "主题").map((i) => i.id)).toEqual(["appearance"]);
  });

  test("无匹配项返回空数组", () => {
    expect(filterSettingsSections(ITEMS, "不存在的关键词xyz")).toEqual([]);
  });
});
