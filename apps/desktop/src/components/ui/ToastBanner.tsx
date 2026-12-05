import type { ReactNode } from "react";
import { AlertTriangle, CheckCircle2, Info, X, XCircle } from "lucide-react";
import { Button } from "./Button";

export type BannerTone = "info" | "warn" | "ok" | "err";

const TONE_ICONS: Record<BannerTone, ReactNode> = {
  info: <Info size={15} style={{ color: "var(--zf-info)", flexShrink: 0 }} />,
  warn: <AlertTriangle size={15} style={{ color: "var(--zf-warn)", flexShrink: 0 }} />,
  ok: <CheckCircle2 size={15} style={{ color: "var(--zf-ok)", flexShrink: 0 }} />,
  err: <XCircle size={15} style={{ color: "var(--zf-err)", flexShrink: 0 }} />,
};

export function ToastBanner({
  tone = "info",
  children,
  onClose,
}: {
  tone?: BannerTone;
  children: ReactNode;
  onClose?: () => void;
}) {
  return (
    <div className={`zf-banner zf-banner-${tone}`}>
      <div style={{ display: "flex", alignItems: "center", gap: 9, minWidth: 0 }}>
        {TONE_ICONS[tone]}
        <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{children}</span>
      </div>
      {onClose && (
        <Button variant="ghost" size="xs" onClick={onClose} aria-label="关闭通知">
          <X size={13} />
        </Button>
      )}
    </div>
  );
}
