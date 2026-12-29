import {
  AlignCenterHorizontal,
  AlignCenterVertical,
  AlignEndHorizontal,
  AlignEndVertical,
  AlignHorizontalDistributeCenter,
  AlignStartHorizontal,
  AlignStartVertical,
  AlignVerticalDistributeCenter,
  ArrowDown,
  ArrowRight,
  Grid3X3,
  Hand,
  Maximize2,
  MousePointer2,
} from "lucide-react";
import { Button } from "../../ui";
import type { AlignMode, DistributeAxis, LayoutDirection } from "./types";

interface Props {
  direction: LayoutDirection;
  onChangeDirection: (dir: LayoutDirection) => void;
  interactMode?: "pan" | "select";
  onChangeInteractMode?: (mode: "pan" | "select") => void;
  gridSnap?: boolean;
  onToggleGridSnap?: () => void;
  zoomPercent: number;
  onResetZoom: () => void;
  onFitView: () => void;
  selectedCount?: number;
  readOnly?: boolean;
  onAlign?: (mode: AlignMode) => void;
  onDistribute?: (axis: DistributeAxis) => void;
  showEditTools?: boolean;
}

/** 画布悬浮视图控制条与多选对齐分布浮条。 */
export function CanvasFloatingControls({
  direction,
  onChangeDirection,
  interactMode = "pan",
  onChangeInteractMode,
  gridSnap = false,
  onToggleGridSnap,
  zoomPercent,
  onResetZoom,
  onFitView,
  selectedCount = 0,
  readOnly = false,
  onAlign,
  onDistribute,
  showEditTools = true,
}: Props) {
  return (
    <>
      <div className="zf-canvas-hud-bar nodrag nopan" role="toolbar" aria-label="画布视图控制">
        {showEditTools && onChangeInteractMode && (
          <>
            <Button
              variant="ghost"
              size="icon"
              className={interactMode === "pan" ? "zf-canvas-hud-btn is-active" : "zf-canvas-hud-btn"}
              title="抓手平移模式"
              aria-label="抓手平移模式"
              aria-pressed={interactMode === "pan"}
              onClick={() => onChangeInteractMode("pan")}
            >
              <Hand size={13} strokeWidth={1.5} />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              className={interactMode === "select" ? "zf-canvas-hud-btn is-active" : "zf-canvas-hud-btn"}
              title="框选模式（也可按住 Shift 拖动框选）"
              aria-label="框选模式"
              aria-pressed={interactMode === "select"}
              onClick={() => onChangeInteractMode("select")}
            >
              <MousePointer2 size={13} strokeWidth={1.5} />
            </Button>
            <span className="zf-canvas-hud-sep" aria-hidden="true" />
          </>
        )}

        <Button
          variant="ghost"
          size="xs"
          title={direction === "TB" ? "切换为从左到右布局（LR）" : "切换为从上到下布局（TB）"}
          aria-label="切换布局方向"
          onClick={() => onChangeDirection(direction === "TB" ? "LR" : "TB")}
        >
          {direction === "TB" ? (
            <>
              <ArrowDown size={12} strokeWidth={1.5} /> 竖向
            </>
          ) : (
            <>
              <ArrowRight size={12} strokeWidth={1.5} /> 横向
            </>
          )}
        </Button>

        {showEditTools && onToggleGridSnap && (
          <Button
            variant="ghost"
            size="icon"
            className={gridSnap ? "zf-canvas-hud-btn is-active" : "zf-canvas-hud-btn"}
            title={gridSnap ? "关闭 16px 网格吸附" : "开启 16px 网格吸附"}
            aria-label="切换网格吸附"
            aria-pressed={gridSnap}
            onClick={onToggleGridSnap}
          >
            <Grid3X3 size={13} strokeWidth={1.5} />
          </Button>
        )}

        <span className="zf-canvas-hud-sep" aria-hidden="true" />

        <button
          type="button"
          className="zf-canvas-zoom-btn zf-tabular"
          title="点击重置缩放为 100%"
          aria-label={`当前缩放 ${zoomPercent}%，点击重置为 100%`}
          onClick={onResetZoom}
        >
          {zoomPercent}%
        </button>

        <Button
          variant="ghost"
          size="icon"
          title="适配视图 (F)"
          aria-label="适配视图"
          onClick={onFitView}
        >
          <Maximize2 size={12} strokeWidth={1.5} />
        </Button>
      </div>

      {showEditTools && !readOnly && selectedCount >= 2 && onAlign && onDistribute && (
        <div className="zf-canvas-align-bar nodrag nopan" role="toolbar" aria-label="多选对齐与分布">
          <span className="zf-canvas-align-count zf-tabular">{selectedCount} 项</span>
          <span className="zf-canvas-hud-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            title="左对齐"
            aria-label="左对齐"
            onClick={() => onAlign("left")}
          >
            <AlignStartVertical size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="水平居中"
            aria-label="水平居中"
            onClick={() => onAlign("centerX")}
          >
            <AlignCenterVertical size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="右对齐"
            aria-label="右对齐"
            onClick={() => onAlign("right")}
          >
            <AlignEndVertical size={13} strokeWidth={1.5} />
          </Button>
          <span className="zf-canvas-hud-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            title="顶对齐"
            aria-label="顶对齐"
            onClick={() => onAlign("top")}
          >
            <AlignStartHorizontal size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="垂直居中"
            aria-label="垂直居中"
            onClick={() => onAlign("centerY")}
          >
            <AlignCenterHorizontal size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="底对齐"
            aria-label="底对齐"
            onClick={() => onAlign("bottom")}
          >
            <AlignEndHorizontal size={13} strokeWidth={1.5} />
          </Button>
          <span className="zf-canvas-hud-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            disabled={selectedCount < 3}
            title="水平等距分布（至少选中 3 个节点）"
            aria-label="水平等距分布"
            onClick={() => onDistribute("horizontal")}
          >
            <AlignHorizontalDistributeCenter size={13} strokeWidth={1.5} />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            disabled={selectedCount < 3}
            title="垂直等距分布（至少选中 3 个节点）"
            aria-label="垂直等距分布"
            onClick={() => onDistribute("vertical")}
          >
            <AlignVerticalDistributeCenter size={13} strokeWidth={1.5} />
          </Button>
        </div>
      )}
    </>
  );
}
