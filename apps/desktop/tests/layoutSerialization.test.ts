import { describe, expect, test } from "bun:test";
import {
  parseLayoutJson,
  serializeLayoutJson,
  serializeLayoutSignature,
} from "../src/components/studio/studioModel";
import {
  CARD_MAX_WIDTH,
  computeNodeCardWidth,
} from "../src/components/studio/studioLayout";

describe("layout JSON v1 serialization", () => {
  test("兼容旧版仅包含 nodes 的 layout.json，默认 direction 为 TB", () => {
    const legacy = JSON.stringify({
      schema: "zeroflow-layout/v1",
      nodes: { intake: { x: 100.4, y: 200.6, collapsed: false } },
    });
    const parsed = parseLayoutJson(legacy);
    expect(parsed.direction).toBe("TB");
    expect(parsed.positions).toEqual({ intake: { x: 100.4, y: 200.6 } });
    expect(parsed.edgeRoutes).toEqual({});
  });

  test("无损往返 direction 与 edgeRoutes 并取整坐标", () => {
    const json = serializeLayoutJson(
      { intake: { x: 120.7, y: 40.2 } },
      "LR",
      {
        e1: {
          points: [
            { x: 120.4, y: 80.6 },
            { x: 260.9, y: 80.1 },
          ],
          labelPos: { x: 190.2, y: 80.4 },
        },
      }
    );
    const parsed = parseLayoutJson(json);
    expect(parsed.direction).toBe("LR");
    expect(parsed.positions.intake).toEqual({ x: 121, y: 40 });
    expect(parsed.edgeRoutes.e1.points).toEqual([
      { x: 120, y: 81 },
      { x: 261, y: 80 },
    ]);
    expect(parsed.edgeRoutes.e1.labelPos).toEqual({ x: 190, y: 80 });
  });

  test("非法 JSON 安全返回空默认值", () => {
    const parsed = parseLayoutJson("{not-valid");
    expect(parsed).toEqual({ positions: {}, direction: "TB", edgeRoutes: {} });
  });

  test("serializeLayoutSignature 在 direction 变化时签名不同", () => {
    const pos = { a: { x: 10, y: 20 } };
    expect(serializeLayoutSignature(pos, "TB")).not.toBe(
      serializeLayoutSignature(pos, "LR")
    );
  });

  test("computeNodeCardWidth 上限与 CARD_MAX_WIDTH 一致（4 端口不再被 300px 夹断）", () => {
    expect(CARD_MAX_WIDTH).toBe(420);
    expect(computeNodeCardWidth(4)).toBe(388);
    expect(computeNodeCardWidth(8)).toBe(420);
  });
});
