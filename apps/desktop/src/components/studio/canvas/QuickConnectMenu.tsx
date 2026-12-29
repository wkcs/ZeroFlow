import { useEffect, useRef } from "react";
import { FolderTree, Plus } from "lucide-react";

interface Props {
  open: boolean;
  screenX: number;
  screenY: number;
  onCreateTask: () => void;
  onCreateSubflow: () => void;
  onClose: () => void;
}

/** 拖线放手到空白区域时弹出的快捷建节点并连接菜单。 */
export function QuickConnectMenu({
  open,
  screenX,
  screenY,
  onCreateTask,
  onCreateSubflow,
  onClose,
}: Props) {
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        onClose();
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      ref={menuRef}
      className="zf-quick-connect-menu nodrag nopan"
      style={{ left: screenX, top: screenY }}
      role="menu"
      aria-label="快捷创建并连接节点"
    >
      <div className="zf-quick-connect-title">创建并连接</div>
      <button type="button" className="zf-quick-connect-item" role="menuitem" onClick={onCreateTask}>
        <Plus size={13} strokeWidth={1.5} />
        <span>任务节点</span>
      </button>
      <button type="button" className="zf-quick-connect-item" role="menuitem" onClick={onCreateSubflow}>
        <FolderTree size={13} strokeWidth={1.5} />
        <span>子工作流节点</span>
      </button>
    </div>
  );
}
