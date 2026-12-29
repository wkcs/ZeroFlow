import { useCallback, useRef, useState } from "react";
import type { CanvasHistorySnapshot } from "./types";

function cloneSnapshot(s: CanvasHistorySnapshot): CanvasHistorySnapshot {
  const positions: CanvasHistorySnapshot["positions"] = {};
  for (const [k, p] of Object.entries(s.positions)) {
    positions[k] = { x: p.x, y: p.y };
  }
  const edgeRoutes: CanvasHistorySnapshot["edgeRoutes"] = {};
  for (const [k, r] of Object.entries(s.edgeRoutes)) {
    edgeRoutes[k] = {
      points: r.points.map((pt) => ({ x: pt.x, y: pt.y })),
      ...(r.labelPos ? { labelPos: { x: r.labelPos.x, y: r.labelPos.y } } : {}),
    };
  }
  return {
    yaml: s.yaml,
    direction: s.direction,
    positions,
    edgeRoutes,
  };
}

/** 统一管理画布 YAML + 节点坐标 + 方向 + 边路由的 Undo/Redo 栈。 */
export function useCanvasHistory(limit = 50) {
  // 使用 ref 同步维护栈内容，避免 React 19 异步批处理导致 undo/redo 返回 null
  const undoStackRef = useRef<CanvasHistorySnapshot[]>([]);
  const redoStackRef = useRef<CanvasHistorySnapshot[]>([]);
  const [canUndo, setCanUndo] = useState(false);
  const [canRedo, setCanRedo] = useState(false);
  const lastMergeAtRef = useRef<number>(0);

  const syncFlags = useCallback(() => {
    setCanUndo(undoStackRef.current.length > 0);
    setCanRedo(redoStackRef.current.length > 0);
  }, []);

  /** 记录变更前的快照；处于合并窗口内时仅刷新重做栈。 */
  const record = useCallback(
    (prevSnapshot: CanvasHistorySnapshot, mergeWindowMs = 0) => {
      const now = Date.now();
      const shouldMerge =
        mergeWindowMs > 0 && now - lastMergeAtRef.current < mergeWindowMs;
      lastMergeAtRef.current = now;
      if (shouldMerge) {
        redoStackRef.current = [];
        syncFlags();
        return;
      }
      undoStackRef.current = [
        ...undoStackRef.current.slice(-(limit - 1)),
        cloneSnapshot(prevSnapshot),
      ];
      redoStackRef.current = [];
      syncFlags();
    },
    [limit, syncFlags]
  );

  /** 撤销到上一个快照，并将当前快照压入重做栈。 */
  const undo = useCallback(
    (currentSnapshot: CanvasHistorySnapshot): CanvasHistorySnapshot | null => {
      const prev = undoStackRef.current;
      if (prev.length === 0) return null;
      const target = prev[prev.length - 1];
      undoStackRef.current = prev.slice(0, -1);
      redoStackRef.current = [
        ...redoStackRef.current.slice(-(limit - 1)),
        cloneSnapshot(currentSnapshot),
      ];
      syncFlags();
      return cloneSnapshot(target);
    },
    [limit, syncFlags]
  );

  /** 重做到下一个快照，并将当前快照压入撤销栈。 */
  const redo = useCallback(
    (currentSnapshot: CanvasHistorySnapshot): CanvasHistorySnapshot | null => {
      const prev = redoStackRef.current;
      if (prev.length === 0) return null;
      const target = prev[prev.length - 1];
      redoStackRef.current = prev.slice(0, -1);
      undoStackRef.current = [
        ...undoStackRef.current.slice(-(limit - 1)),
        cloneSnapshot(currentSnapshot),
      ];
      syncFlags();
      return cloneSnapshot(target);
    },
    [limit, syncFlags]
  );

  /** 清空撤销/重做历史与合并计时。 */
  const reset = useCallback(() => {
    undoStackRef.current = [];
    redoStackRef.current = [];
    lastMergeAtRef.current = 0;
    syncFlags();
  }, [syncFlags]);

  return {
    canUndo,
    canRedo,
    record,
    undo,
    redo,
    reset,
  };
}
