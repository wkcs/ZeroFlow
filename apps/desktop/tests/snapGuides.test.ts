import { describe, expect, test } from "bun:test";
import { computeSnapPosition } from "../src/components/studio/canvas/snapGuides";
import type { NodeRect } from "../src/components/studio/canvas/types";

describe("computeSnapPosition", () => {
  const others: NodeRect[] = [
    { id: "anchor", x: 200, y: 100, width: 200, height: 100 },
  ];

  test("接近其他节点左边缘或中心线时自动吸附并产出参考线", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 203, y: 260, width: 200, height: 100 },
      others,
      { zoom: 1, threshold: 6 }
    );
    expect(res.x).toBe(200);
    expect(res.y).toBe(260);
    expect(res.guides.some((g) => g.axis === "x" && g.value === 200)).toBe(true);
  });

  test("接近其他节点水平/垂直中心线时自动吸附", () => {
    // anchor 中心点为 (300, 150)；drag 尺寸为 100x60，中心在 (x+50, y+30)
    const res = computeSnapPosition(
      { id: "drag", x: 247, y: 123, width: 100, height: 60 },
      others,
      { zoom: 1, threshold: 6 }
    );
    expect(res.x).toBe(250);
    expect(res.y).toBe(120);
    expect(res.guides).toEqual([
      { axis: "x", value: 300 },
      { axis: "y", value: 150 },
    ]);
  });

  test("超出阈值不吸附且不显示参考线", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 240, y: 260, width: 200, height: 100 },
      others,
      { zoom: 1, threshold: 6 }
    );
    expect(res.x).toBe(240);
    expect(res.guides).toHaveLength(0);
  });

  test("低缩放比例下按 6/zoom 自适应放宽吸附阈值", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 210, y: 260, width: 200, height: 100 },
      others,
      { zoom: 0.5, threshold: 6 }
    );
    // threshold = 6 / 0.5 = 12，diff = 10 应命中吸附
    expect(res.x).toBe(200);
    expect(res.guides.some((g) => g.axis === "x" && g.value === 200)).toBe(true);
  });

  test("开启网格吸附时对齐到 8px 栅格且不输出对齐参考线", () => {
    const res = computeSnapPosition(
      { id: "drag", x: 13, y: 27, width: 200, height: 100 },
      others,
      { gridEnabled: true, gridSize: 8 }
    );
    expect(res.x).toBe(16);
    expect(res.y).toBe(24);
    expect(res.guides).toHaveLength(0);
  });
});
