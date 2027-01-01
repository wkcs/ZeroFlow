import type { FlowDetail } from "../../types";

/** 节点实时过渡态集合（用于判断子树中是否仍有正在推进的动态/校验节点）。 */
export const LIVE_TRANSIENT_NODE_STATUSES = new Set(["expanding", "verifying"]);

/** 可显式中止的等待态节点集合。 */
export const STOPPABLE_WAITING_STATUSES = new Set([
  "waiting_for_approval",
  "waiting_approval",
  "waiting_plan_approval",
  "waiting_review",
]);

/** 判断指定根节点或其任意后代节点当前是否处于活跃运行/等待态。 */
export function hasActiveInSubtree(
  rootKey: string,
  d: FlowDetail,
  includeWaiting = false
): boolean {
  const activeSet = new Set(d.active_nodes ?? []);
  if (activeSet.has(rootKey)) return true;
  const prefix = `${rootKey}/`;
  for (const nk of activeSet) {
    if (nk.startsWith(prefix)) return true;
  }
  const byKey = new Map(d.nodes.map((n) => [n.node_key, n]));
  const childrenMap = new Map<string, typeof d.nodes>();
  for (const n of d.nodes) {
    if (n.parent_node_key) {
      const list = childrenMap.get(n.parent_node_key) ?? [];
      list.push(n);
      childrenMap.set(n.parent_node_key, list);
    }
  }
  const visited = new Set<string>();
  const stack = [rootKey];
  while (stack.length > 0) {
    const cur = stack.pop()!;
    if (visited.has(cur)) continue;
    visited.add(cur);
    if (activeSet.has(cur)) return true;
    const node = byKey.get(cur);
    if (
      node &&
      (LIVE_TRANSIENT_NODE_STATUSES.has(node.status) ||
        (includeWaiting && STOPPABLE_WAITING_STATUSES.has(node.status)))
    ) {
      return true;
    }
    for (const child of childrenMap.get(cur) ?? []) {
      stack.push(child.node_key);
    }
  }
  return false;
}

export const RIGHT_PANE_WIDTH_STORAGE_KEY = "zeroflow.flowDetail.browserWidth.v5";
export const DEFAULT_RIGHT_PANE_WIDTH = 560;
export const MIN_CENTER_PANE_WIDTH = 360;
export const MIN_RIGHT_PANE_WIDTH = 340;
export const RESIZER_SIZE = 8;

export function clamp(val: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(val, min), max);
}

export function loadStoredRightPaneWidth(): number {
  try {
    const raw = window.localStorage.getItem(RIGHT_PANE_WIDTH_STORAGE_KEY);
    if (!raw) return DEFAULT_RIGHT_PANE_WIDTH;
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed)
      ? Math.max(MIN_RIGHT_PANE_WIDTH, parsed)
      : DEFAULT_RIGHT_PANE_WIDTH;
  } catch {
    return DEFAULT_RIGHT_PANE_WIDTH;
  }
}

export function computeEffectiveRightPaneWidth(
  prefRight: number,
  containerWidth: number
): number {
  if (containerWidth <= 0) return prefRight;
  const avail = Math.max(0, containerWidth - RESIZER_SIZE);
  const maxRight = Math.max(MIN_RIGHT_PANE_WIDTH, avail - MIN_CENTER_PANE_WIDTH);
  return Math.round(clamp(prefRight, MIN_RIGHT_PANE_WIDTH, maxRight));
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

/** 保持已有有效选中节点，否则按 workflow → task → 首节点顺序选取默认焦点节点。 */
export function pickDefaultSelectedNodeKey(
  nodes: ReadonlyArray<{ node_key: string; kind: string }>,
  prev: string | null
): string | null {
  if (prev && nodes.some((n) => n.node_key === prev)) return prev;
  return (
    nodes.find((n) => n.kind === "workflow")?.node_key ??
    nodes.find((n) => n.kind === "task")?.node_key ??
    nodes[0]?.node_key ??
    null
  );
}
