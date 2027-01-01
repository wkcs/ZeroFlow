import type { ReactNode } from "react";
import { FolderPlus, MessageSquare, MessageSquarePlus, Plus } from "lucide-react";
import type { WorkspaceRecord } from "../../types";
import { Button, Card, EmptyState, Sheet, SheetHeader } from "../ui";

export interface EmptySessionSheetProps {
  leadingSlot?: ReactNode;
  hasWorkspaces: boolean;
  activeWorkspace: WorkspaceRecord | null;
  onAddProject: () => void;
  onNewSession: (wsId: string) => void;
  onNewPlainChat: (wsId: string) => void;
}

/** 会话页尚无选中或新建会话时的空态 Sheet（区分“尚未添加项目”与“当前项目暂无会话”）。 */
export function EmptySessionSheet({
  leadingSlot,
  hasWorkspaces,
  activeWorkspace,
  onAddProject,
  onNewSession,
  onNewPlainChat,
}: EmptySessionSheetProps) {
  return (
    <Sheet ariaLabel="会话空态">
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        title={activeWorkspace ? activeWorkspace.name : "项目会话"}
      />
      <div
        style={{
          flex: 1,
          display: "flex",
          alignItems: "center",
          justifyContent: "center",
          padding: 24,
        }}
      >
        {!hasWorkspaces ? (
          <Card style={{ maxWidth: 440, width: "100%" }} padding="lg">
            <EmptyState
              icon={<FolderPlus size={20} strokeWidth={1.5} />}
              title="添加项目"
              description="绑定代码仓库后即可发起会话"
              action={
                <Button variant="primary" size="md" onClick={onAddProject}>
                  <FolderPlus size={14} strokeWidth={1.5} /> 添加项目
                </Button>
              }
            />
          </Card>
        ) : (
          <Card style={{ maxWidth: 440, width: "100%" }} padding="lg">
            <EmptyState
              icon={<MessageSquarePlus size={20} strokeWidth={1.5} />}
              title={activeWorkspace ? `「${activeWorkspace.name}」暂无会话` : "选择或新建会话"}
              description="从左侧选择或新建工作流与对话"
              action={
                activeWorkspace ? (
                  <div style={{ display: "flex", gap: 8, justifyContent: "center" }}>
                    <Button
                      variant="primary"
                      size="md"
                      onClick={() => onNewSession(activeWorkspace.id)}
                    >
                      <Plus size={14} strokeWidth={1.5} /> 新建会话
                    </Button>
                    <Button
                      variant="secondary"
                      size="md"
                      onClick={() => onNewPlainChat(activeWorkspace.id)}
                    >
                      <MessageSquare size={14} strokeWidth={1.5} /> 新建普通对话
                    </Button>
                  </div>
                ) : undefined
              }
            />
          </Card>
        )}
      </div>
    </Sheet>
  );
}
