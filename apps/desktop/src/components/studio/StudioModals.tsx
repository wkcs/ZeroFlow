import type { MutableRefObject } from "react";
import { AlertTriangle, Lock, Play, Upload } from "lucide-react";
import { LOCAL_HOST_ID, type HostId, type WorkspaceRecord } from "../../types";
import { isImeKeyEvent } from "../../utils/ime";
import { FlowLaunchForm } from "../flow/FlowLaunchForm";
import {
  Button,
  Field,
  Input,
  Modal,
  SegmentedControl,
  Select,
  type SelectOption,
} from "../ui";

export interface StudioModalsProps {
  docName: string;
  docId: string;
  docVersion: string;
  publishing: boolean;
  isCurrentBuiltin: boolean;
  hasRemoteHosts: boolean;
  targetHostSelectOptions: SelectOption[];
  // 新建工作流弹窗
  newCanvasOpen: boolean;
  onCloseNewCanvas: () => void;
  newWfName: string;
  onChangeNewWfName: (v: string) => void;
  newWfId: string;
  onChangeNewWfId: (v: string) => void;
  newWfVersion: string;
  onChangeNewWfVersion: (v: string) => void;
  newWfPreset: "blank" | "single";
  onChangeNewWfPreset: (v: "blank" | "single") => void;
  newWfIdBuiltin: boolean;
  newWfIdValid: boolean;
  onCreateNewCanvas: () => void;
  // 内置工作流派生重命名弹窗
  renamePublishOpen: boolean;
  renameAfterPublishRef: MutableRefObject<unknown>;
  onCloseRenamePublish: () => void;
  renameSourceLabel: string;
  renameWfName: string;
  onChangeRenameWfName: (v: string) => void;
  renameWfId: string;
  onChangeRenameWfId: (v: string) => void;
  renameWfVersion: string;
  onChangeRenameWfVersion: (v: string) => void;
  renameWfIdBuiltin: boolean;
  renameWfIdValid: boolean;
  renameWillOverwriteCustom: boolean;
  renameTargetHostId: HostId;
  onChangeRenameTargetHostId: (v: HostId) => void;
  isRenameTargetOnline: boolean;
  onConfirmRenamePublish: () => void;
  // 选择目标主机发布弹窗
  publishTargetModalOpen: boolean;
  onClosePublishTargetModal: () => void;
  publishTargetHostId: HostId;
  onChangePublishTargetHostId: (v: HostId) => void;
  isPublishTargetOnline: boolean;
  onConfirmPublishToHost: () => void;
  // 未发布修改离开确认弹窗
  pendingLeave: { kind: "leave" | "close" | string } | null;
  onClosePendingLeave: () => void;
  onConfirmDiscardAndLeave: () => void;
  onConfirmPublishAndLeave: () => void;
  // 试跑草稿弹窗
  runModalOpen: boolean;
  onCloseRunModal: () => void;
  runningDraft: boolean;
  runHostId: HostId;
  onSelectRunHostId: (next: HostId) => void;
  runReadyRuntimeNames: string[];
  runTargetWorkspaces: WorkspaceRecord[];
  runWsLoading: boolean;
  runWorkspaceId: string;
  onChangeRunWorkspaceId: (v: string) => void;
  yamlText: string;
  runInputs: Record<string, unknown>;
  onChangeRunInputs: (next: Record<string, unknown>) => void;
  runInvalidKeys: string[];
  runCustomFlowId: string;
  onChangeRunCustomFlowId: (v: string) => void;
  runOrchMode: string;
  onChangeRunOrchMode: (v: string) => void;
  onConfirmQuickRun: () => void;
}

/** 编排工坊弹窗组：新建工作流、内置副本派生发布、跨主机发布、离开确认与试跑草稿。 */
export function StudioModals(props: StudioModalsProps) {
  const {
    docName,
    docId,
    docVersion,
    publishing,
    isCurrentBuiltin,
    hasRemoteHosts,
    targetHostSelectOptions,
    newCanvasOpen,
    onCloseNewCanvas,
    newWfName,
    onChangeNewWfName,
    newWfId,
    onChangeNewWfId,
    newWfVersion,
    onChangeNewWfVersion,
    newWfPreset,
    onChangeNewWfPreset,
    newWfIdBuiltin,
    newWfIdValid,
    onCreateNewCanvas,
    renamePublishOpen,
    renameAfterPublishRef,
    onCloseRenamePublish,
    renameSourceLabel,
    renameWfName,
    onChangeRenameWfName,
    renameWfId,
    onChangeRenameWfId,
    renameWfVersion,
    onChangeRenameWfVersion,
    renameWfIdBuiltin,
    renameWfIdValid,
    renameWillOverwriteCustom,
    renameTargetHostId,
    onChangeRenameTargetHostId,
    isRenameTargetOnline,
    onConfirmRenamePublish,
    publishTargetModalOpen,
    onClosePublishTargetModal,
    publishTargetHostId,
    onChangePublishTargetHostId,
    isPublishTargetOnline,
    onConfirmPublishToHost,
    pendingLeave,
    onClosePendingLeave,
    onConfirmDiscardAndLeave,
    onConfirmPublishAndLeave,
    runModalOpen,
    onCloseRunModal,
    runningDraft,
    runHostId,
    onSelectRunHostId,
    runReadyRuntimeNames,
    runTargetWorkspaces,
    runWsLoading,
    runWorkspaceId,
    onChangeRunWorkspaceId,
    yamlText,
    runInputs,
    onChangeRunInputs,
    runInvalidKeys,
    runCustomFlowId,
    onChangeRunCustomFlowId,
    runOrchMode,
    onChangeRunOrchMode,
    onConfirmQuickRun,
  } = props;

  return (
    <>
      {/* 新建工作流 Modal */}
      <Modal
        open={newCanvasOpen}
        onClose={onCloseNewCanvas}
        title="新建工作流"
        footer={
          <>
            <Button variant="ghost" onClick={onCloseNewCanvas}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={!newWfIdValid}
              onClick={onCreateNewCanvas}
            >
              创建
            </Button>
          </>
        }
      >
        <Field label="工作流名称">
          <Input
            autoFocus
            value={newWfName}
            placeholder="新建工作流"
            onChange={(e) => onChangeNewWfName(e.target.value)}
            onKeyDown={(e) => {
              if (isImeKeyEvent(e)) return;
              if (e.key === "Enter" && newWfIdValid) onCreateNewCanvas();
            }}
          />
        </Field>
        <div className="zf-form-grid-2">
          <Field
            label="工作流 ID"
            hint={
              newWfIdBuiltin
                ? "该 ID 为市场内置工作流保留，请使用其他 ID"
                : !newWfIdValid
                ? "小写字母开头，仅含小写字母/数字/-/_"
                : undefined
            }
          >
            <Input
              className="zf-mono"
              value={newWfId}
              placeholder="new-workflow"
              onChange={(e) => onChangeNewWfId(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (e.key === "Enter" && newWfIdValid) onCreateNewCanvas();
              }}
            />
          </Field>
          <Field label="版本">
            <Input
              className="zf-mono"
              value={newWfVersion}
              placeholder="1.0.0"
              onChange={(e) => onChangeNewWfVersion(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (e.key === "Enter" && newWfIdValid) onCreateNewCanvas();
              }}
            />
          </Field>
        </div>
        <Field label="初始结构">
          <SegmentedControl<"blank" | "single">
            fullWidth
            value={newWfPreset}
            onChange={onChangeNewWfPreset}
            options={[
              { value: "blank", label: "空白（开始 → 结束）" },
              { value: "single", label: "单节点（开始 → 任务 → 结束）" },
            ]}
          />
        </Field>
      </Modal>

      {/* 内置工作流重命名并发布 Modal */}
      <Modal
        open={renamePublishOpen}
        onClose={() => {
          if (!publishing) {
            onCloseRenamePublish();
            renameAfterPublishRef.current = null;
          }
        }}
        title="资产插件工作流为只读 · 请派生为自定义副本"
        footer={
          <>
            <Button
              variant="ghost"
              disabled={publishing}
              onClick={() => {
                onCloseRenamePublish();
                renameAfterPublishRef.current = null;
              }}
            >
              取消
            </Button>
            <Button
              variant="primary"
              disabled={publishing || !renameWfIdValid || !isRenameTargetOnline}
              onClick={onConfirmRenamePublish}
            >
              <Upload size={13} />
              {publishing ? "发布中..." : "派生并发布"}
            </Button>
          </>
        }
      >
        <div className="zf-studio-builtin-notice">
          <Lock size={15} className="zf-studio-builtin-notice-icon" />
          <span>
            资产插件工作流 <strong>{renameSourceLabel}</strong>{" "}
            为只读不可直接编辑。请填写新的名称与工作流 ID（不含命名空间分隔符 <code className="zf-inline-code">:</code>），将其派生为自定义工作流发布到资产集市。
          </span>
        </div>

        <Field label="新工作流名称">
          <Input
            autoFocus
            value={renameWfName}
            placeholder="工作流名称"
            onChange={(e) => onChangeRenameWfName(e.target.value)}
            onKeyDown={(e) => {
              if (isImeKeyEvent(e)) return;
              if (e.key === "Enter" && renameWfIdValid && isRenameTargetOnline && !publishing) {
                onConfirmRenamePublish();
              }
            }}
          />
        </Field>

        <div className="zf-form-grid-2">
          <Field
            label="新工作流 ID"
            hint={
              renameWfIdBuiltin
                ? "不可使用市场内置工作流 ID，请重命名"
                : !renameWfIdValid
                ? "小写字母开头，仅含小写字母/数字/-/_"
                : renameWillOverwriteCustom
                ? "市场已存在同 ID 与版本的自定义工作流，发布将覆盖该自定义版本"
                : undefined
            }
          >
            <Input
              className="zf-mono"
              value={renameWfId}
              placeholder="my-custom-workflow"
              onChange={(e) => onChangeRenameWfId(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (e.key === "Enter" && renameWfIdValid && isRenameTargetOnline && !publishing) {
                  onConfirmRenamePublish();
                }
              }}
            />
          </Field>
          <Field label="版本">
            <Input
              className="zf-mono"
              value={renameWfVersion}
              placeholder="1.0.0"
              onChange={(e) => onChangeRenameWfVersion(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (e.key === "Enter" && renameWfIdValid && isRenameTargetOnline && !publishing) {
                  onConfirmRenamePublish();
                }
              }}
            />
          </Field>
        </div>
        {hasRemoteHosts && (
          <Field
            label="目标主机"
            hint={
              !isRenameTargetOnline
                ? "目标远端主机当前离线，请重新连接或切换至其他在线主机"
                : renameTargetHostId !== LOCAL_HOST_ID
                  ? "发布到远端主机不会保存本机草稿，也不影响未保存离开提示"
                  : undefined
            }
          >
            <Select
              value={renameTargetHostId}
              onValueChange={onChangeRenameTargetHostId}
              options={targetHostSelectOptions}
            />
          </Field>
        )}
      </Modal>

      {/* 选择目标主机发布工作流 Modal */}
      <Modal
        open={publishTargetModalOpen}
        onClose={() => {
          if (!publishing) onClosePublishTargetModal();
        }}
        title={`发布工作流 · ${docName || docId || "当前工作流"}`}
        size="md"
        footer={
          <>
            <Button
              variant="ghost"
              disabled={publishing}
              onClick={onClosePublishTargetModal}
            >
              取消
            </Button>
            <Button
              variant="primary"
              disabled={publishing || !isPublishTargetOnline}
              onClick={onConfirmPublishToHost}
            >
              <Upload size={13} strokeWidth={1.5} />
              {publishing ? "发布中…" : "确认发布"}
            </Button>
          </>
        }
      >
        <Field
          label="目标主机"
          hint={
            !isPublishTargetOnline
              ? "目标远端主机当前离线，请先重新连接或切换主机"
              : publishTargetHostId === LOCAL_HOST_ID
                ? "发布至本机资产中心并更新当前画布基线"
                : "发布至所选在线远端主机（不会覆盖本机未发布基线；含明文凭据将被拦截）"
          }
        >
          <Select
            value={publishTargetHostId}
            onValueChange={onChangePublishTargetHostId}
            options={targetHostSelectOptions}
          />
        </Field>
      </Modal>

      {/* 未发布修改离开确认 Modal */}
      <Modal
        open={pendingLeave !== null}
        onClose={() => {
          if (!publishing) onClosePendingLeave();
        }}
        title="当前工作流有未发布的修改"
        footer={
          <>
            <Button
              variant="ghost"
              disabled={publishing}
              onClick={onClosePendingLeave}
            >
              取消
            </Button>
            <Button
              variant="danger"
              disabled={publishing}
              onClick={onConfirmDiscardAndLeave}
            >
              {pendingLeave?.kind === "close" ? "不发布，直接关闭" : "不发布，直接离开"}
            </Button>
            <Button
              variant="primary"
              disabled={publishing}
              onClick={onConfirmPublishAndLeave}
            >
              <Upload size={13} />
              {publishing
                ? "发布中..."
                : isCurrentBuiltin
                ? pendingLeave?.kind === "close"
                  ? "重命名发布并关闭"
                  : "重命名发布并离开"
                : pendingLeave?.kind === "close"
                ? "发布并关闭"
                : "发布并离开"}
            </Button>
          </>
        }
      >
        <div className="zf-studio-leave-notice">
          <AlertTriangle size={18} className="zf-studio-leave-icon" />
          <div className="zf-studio-leave-text">
            <div>
              工作流 <strong>{docName || docId || "未命名工作流"}</strong> （
              <code className="zf-inline-code">
                {docId || "draft"}@{docVersion || "1.0.0"}
              </code>
              ） 存在尚未发布的改动。
            </div>
            <div className="zf-studio-leave-sub">
              {pendingLeave?.kind === "close"
                ? "关闭应用前是否先将其发布到资产集市？若直接关闭，未发布的改动将会丢失。"
                : "离开编排器前是否先将其发布？若直接离开，未发布的改动将会丢失。"}
            </div>
          </div>
        </div>
      </Modal>

      {/* 试跑草稿 Modal */}
      <Modal
        open={runModalOpen}
        onClose={() => {
          if (!runningDraft) onCloseRunModal();
        }}
        title={`试跑草稿 · ${docName || docId || "当前工作流"}`}
        size="md"
        footer={
          <>
            <Button variant="ghost" disabled={runningDraft} onClick={onCloseRunModal}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={runningDraft || !runWorkspaceId}
              onClick={onConfirmQuickRun}
            >
              <Play size={13} /> {runningDraft ? "启动中..." : "启动并打开画布"}
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          {hasRemoteHosts && (
            <Field
              label="目标主机"
              hint={
                runReadyRuntimeNames.length > 0
                  ? `就绪运行时（${runReadyRuntimeNames.length}）：${runReadyRuntimeNames.join("、")}`
                  : "目标主机暂无就绪运行时，启动前请确认该主机环境"
              }
            >
              <Select
                value={runHostId}
                onValueChange={onSelectRunHostId}
                options={targetHostSelectOptions}
              />
            </Field>
          )}
          <Field
            label="目标项目"
            hint={
              runWsLoading
                ? "正在加载目标主机项目…"
                : runTargetWorkspaces.length === 0
                  ? "该主机暂无项目，请先在左侧添加项目"
                  : undefined
            }
          >
            <Select
              value={runWorkspaceId}
              disabled={runWsLoading || runTargetWorkspaces.length === 0}
              onValueChange={onChangeRunWorkspaceId}
              options={
                runTargetWorkspaces.length === 0
                  ? [{ value: "", label: "暂无可用项目" }]
                  : runTargetWorkspaces.map((ws) => ({
                      value: ws.id,
                      label: ws.name,
                      textLabel: `${ws.name} ${ws.root_path}`,
                      meta: ws.root_path,
                    }))
              }
            />
          </Field>
          <FlowLaunchForm
            workflowYaml={yamlText}
            values={runInputs}
            onChangeValues={onChangeRunInputs}
            invalidKeys={runInvalidKeys}
            customFlowId={runCustomFlowId}
            onChangeCustomFlowId={onChangeRunCustomFlowId}
            orchestrationMode={runOrchMode}
            onChangeOrchestrationMode={onChangeRunOrchMode}
          />
        </div>
      </Modal>
    </>
  );
}
