import type { ReactNode } from "react";
import { AlertTriangle, RefreshCw } from "lucide-react";
import { LOCAL_HOST_ID, type HostConnectionPhase, type HostId } from "../../types";
import { HostConnectionBanner } from "../remote/HostConnectionBanner";
import { Button, Card, EmptyState, Sheet, SheetHeader } from "../ui";

export interface FlowDetailLoadingSheetProps {
  leadingSlot?: ReactNode;
  hostId: HostId;
  hostPhase: HostConnectionPhase;
  workspaceName?: string | null;
  loadError: string | null;
  onRetry: () => void;
  onOpenRemoteSettings?: () => void;
}

/** 工作流详情尚未就绪时的占位 Sheet：区分远端待连接、加载中与可重试的明确错误，杜绝永久卡死在「加载中…」。 */
export function FlowDetailLoadingSheet({
  leadingSlot,
  hostId,
  hostPhase,
  workspaceName,
  loadError,
  onRetry,
  onOpenRemoteSettings,
}: FlowDetailLoadingSheetProps) {
  const waitingHost = hostId !== LOCAL_HOST_ID && hostPhase !== "connected";
  const showError = !waitingHost && Boolean(loadError);

  return (
    <Sheet className="zf-flow-chat-pane" ariaLabel="编排对话加载中">
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        title={workspaceName ?? "工作流会话"}
      />
      <HostConnectionBanner hostId={hostId} onOpenRemoteSettings={onOpenRemoteSettings} />
      <Card padding="lg" style={{ margin: "32px auto", maxWidth: 420 }}>
        <EmptyState
          icon={showError ? <AlertTriangle size={18} strokeWidth={1.5} /> : undefined}
          title={
            waitingHost
              ? "等待远端主机连接…"
              : showError
                ? "加载会话失败"
                : "加载中…"
          }
          description={showError ? loadError ?? undefined : undefined}
          action={
            showError ? (
              <Button variant="secondary" size="sm" onClick={onRetry}>
                <RefreshCw size={13} strokeWidth={1.5} /> 重试
              </Button>
            ) : undefined
          }
        />
      </Card>
    </Sheet>
  );
}
