/**
 * 全局共享的工作流画布圆角微弧开放端头定义：
 * - 统一挂载在 App.tsx 顶层常驻零尺寸 SVG 内，避免多画布同时挂载且其中之一
 *   display: none 时发生 SVG url(#id) 命中隐藏节点而端头消失的问题；
 * - 端头采用 8x8 圆角微弧开放 V 尖，彻底替代粗重尖锐的 16x16 实心三角箭头；
 * - 着色完全引用 --zf-* CSS 变量，随主题与亮/暗模式自动实时联动。
 */

export type FlowEdgeMarkerTone =
  | "idle"
  | "active"
  | "done"
  | "warn"
  | "err"
  | "dynamic"
  | "accent";

const MARKER_TONES: ReadonlyArray<{ tone: FlowEdgeMarkerTone; stroke: string }> = [
  { tone: "idle", stroke: "var(--zf-border-strong)" },
  { tone: "active", stroke: "var(--zf-info)" },
  { tone: "done", stroke: "var(--zf-ok)" },
  { tone: "warn", stroke: "var(--zf-warn)" },
  { tone: "err", stroke: "var(--zf-err)" },
  { tone: "dynamic", stroke: "var(--zf-dynamic)" },
  { tone: "accent", stroke: "var(--zf-accent)" },
];

/**
 * 获取指定语义色调对应的 SVG marker ID：
 * React Flow 的 `Edge.markerEnd` 接收字符串时会自动包装为 `url('#<id>')`，
 * 因此这里必须返回裸 ID，切勿再套一层 `url(#...)`。
 */
export function resolveFlowEdgeMarkerId(tone: FlowEdgeMarkerTone): string {
  return `zf-edge-marker-${tone}`;
}

/** 将历史 CSS 变量颜色字符串映射为标准端头语义色调。 */
export function resolveFlowEdgeMarkerToneFromColor(color: string): FlowEdgeMarkerTone {
  if (color.includes("--zf-accent")) return "accent";
  if (color.includes("--zf-err")) return "err";
  if (color.includes("--zf-ok")) return "done";
  if (color.includes("--zf-warn")) return "warn";
  if (color.includes("--zf-info")) return "active";
  if (color.includes("--zf-dynamic")) return "dynamic";
  return "idle";
}

export function FlowEdgeMarkerDefs() {
  return (
    <svg
      aria-hidden="true"
      focusable="false"
      data-zf-edge-markers="true"
      style={{
        position: "absolute",
        width: 0,
        height: 0,
        overflow: "hidden",
        pointerEvents: "none",
      }}
    >
      <defs>
        {MARKER_TONES.map(({ tone, stroke }) => (
          <marker
            key={tone}
            id={`zf-edge-marker-${tone}`}
            viewBox="0 0 8 8"
            refX="6.4"
            refY="4"
            markerWidth="8"
            markerHeight="8"
            orient="auto-start-reverse"
            markerUnits="strokeWidth"
          >
            <path
              d="M 1.75 1.85 Q 4.9 4 6.2 4 Q 4.9 4 1.75 6.15"
              fill="none"
              stroke={stroke}
              strokeWidth="1.35"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </marker>
        ))}
      </defs>
    </svg>
  );
}
