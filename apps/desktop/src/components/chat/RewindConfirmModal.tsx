/**
 * 3 级原生回退确认弹窗（`RewindConfirmModal`）与两阶段暂存回退横幅（`StagedRewindBanner`）。
 *
 * - 严格按运行时能力渲染：
 *   - `rewindMode === "history-and-files"`：提供「回退历史并恢复文件」与「仅回退对话历史」两个单选选项；
 *   - `rewindMode === "history-only"`：明确说明「仅回退会话历史，工作区文件保持不变」，绝不渲染文件恢复选项；
 *   - `rewindMode === "none"`：时间线已彻底隐藏入口，本弹窗亦防御性返回 `null`。
 * - 通过既有 `<Modal />`（Portal + `modalStack`）渲染，文案克制不超过两句。
 */

import { useEffect, useState } from "react";
import { FileClock, History, Undo2 } from "lucide-react";
import { useI18n } from "../../i18n";
import type { RewindSupport, StagedRewindState } from "../../types";
import { Button, Modal } from "../ui";

export interface RewindConfirmModalProps {
  open: boolean;
  rewindMode: RewindSupport;
  submitting?: boolean;
  onConfirm: (revertFiles: boolean) => Promise<void> | void;
  onClose: () => void;
}

export function RewindConfirmModal({
  open,
  rewindMode,
  submitting = false,
  onConfirm,
  onClose,
}: RewindConfirmModalProps) {
  const { t } = useI18n();
  const [revertFiles, setRevertFiles] = useState(rewindMode === "history-and-files");

  // 每次打开弹窗时根据当前运行时真实能力重置默认回退方式
  useEffect(() => {
    if (open) {
      setRevertFiles(rewindMode === "history-and-files");
    }
  }, [open, rewindMode]);

  if (!open || rewindMode === "none") {
    return null;
  }

  const supportsFileRevert = rewindMode === "history-and-files";

  return (
    <Modal
      open={open}
      onClose={submitting ? () => {} : onClose}
      title={t("runtimeV3.rewind.title")}
      size="md"
      footer={
        <>
          <Button variant="secondary" size="sm" disabled={submitting} onClick={onClose}>
            {t("common.cancel")}
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={submitting}
            onClick={() => void onConfirm(supportsFileRevert ? revertFiles : false)}
          >
            {submitting ? t("runtimeV3.rewind.rewinding") : t("runtimeV3.rewind.confirm")}
          </Button>
        </>
      }
    >
      <div className="zf-rewind-modal-body">
        <p className="zf-rewind-desc">
          {supportsFileRevert
            ? t("runtimeV3.rewind.historyAndFilesDesc")
            : t("runtimeV3.rewind.historyOnlyDesc")}
        </p>

        {supportsFileRevert && (
          <div className="zf-rewind-options" role="radiogroup" aria-label={t("runtimeV3.rewind.title")}>
            <button
              type="button"
              role="radio"
              aria-checked={revertFiles}
              disabled={submitting}
              className={`zf-rewind-option ${revertFiles ? "is-selected" : ""}`.trim()}
              onClick={() => setRevertFiles(true)}
            >
              <span className="zf-rewind-option-main">
                <FileClock size={15} strokeWidth={1.5} aria-hidden="true" />
                <span>{t("runtimeV3.rewind.modeHistoryAndFiles")}</span>
              </span>
              <span className="zf-rewind-option-radio" aria-hidden="true">
                {revertFiles && <span className="zf-rewind-option-radio-dot" />}
              </span>
            </button>

            <button
              type="button"
              role="radio"
              aria-checked={!revertFiles}
              disabled={submitting}
              className={`zf-rewind-option ${!revertFiles ? "is-selected" : ""}`.trim()}
              onClick={() => setRevertFiles(false)}
            >
              <span className="zf-rewind-option-main">
                <History size={15} strokeWidth={1.5} aria-hidden="true" />
                <span>{t("runtimeV3.rewind.modeHistoryOnly")}</span>
              </span>
              <span className="zf-rewind-option-radio" aria-hidden="true">
                {!revertFiles && <span className="zf-rewind-option-radio-dot" />}
              </span>
            </button>
          </div>
        )}
      </div>
    </Modal>
  );
}

export interface StagedRewindBannerProps {
  stagedRewind: StagedRewindState | null;
  busy?: boolean;
  onUnrevert?: () => Promise<void> | void;
  onCommit?: () => Promise<void> | void;
}

/** 两阶段原生回退暂存状态单行柔和横幅（位于输入栏正上方）。 */
export function StagedRewindBanner({
  stagedRewind,
  busy = false,
  onUnrevert,
  onCommit,
}: StagedRewindBannerProps) {
  const { t } = useI18n();
  if (!stagedRewind) return null;

  return (
    <div className="zf-staged-rewind-banner" role="status" aria-live="polite">
      <span className="zf-staged-rewind-left">
        <Undo2 size={13} strokeWidth={1.5} aria-hidden="true" />
        <span>{t("runtimeV3.rewind.stagedNotice")}</span>
      </span>
      <span className="zf-staged-rewind-actions">
        {onUnrevert && (
          <button
            type="button"
            className="zf-staged-rewind-btn"
            disabled={busy}
            onClick={() => void onUnrevert()}
          >
            {t("runtimeV3.rewind.unrevert")}
          </button>
        )}
        {onCommit && (
          <button
            type="button"
            className="zf-staged-rewind-btn is-primary"
            disabled={busy}
            onClick={() => void onCommit()}
          >
            {t("runtimeV3.rewind.commit")}
          </button>
        )}
      </span>
    </div>
  );
}
